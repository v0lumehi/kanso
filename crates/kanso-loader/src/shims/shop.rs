//! `nn::ec` take-overs: the shop applet pages, the purchased-item queue and the shop service accessor.
//!
//! Kanso has no shop. The SDK's own `nn::ec` talks to `nim:eca`, which a process of Kanso cannot use (its session
//! fails with 0xF601); its `InitializePurchasedEvent` then reads the missing service object through a null pointer and
//! the process dies (Minecraft for Nintendo Switch after the start screen, run 2026-12-10-minecraft16). The behaviour
//! follows nxkit (`nxkit-svc-system/src/sdk/shop.rs`):
//!
//! - A `ShowShop*` call logs and returns, as if the player closed the shop at once.
//! - The purchased-item queue is empty; every watcher gets the same event, which is never signalled.
//! - The shop service accessor never initializes, so no request is sent. A response is complete at once and holds
//!   nothing.

use core::sync::atomic::AtomicU64;

use alloc::boxed::Box;

use crate::elf_link::Linker;
use crate::prof::SpinLock;
use crate::shims::core::log_rust;
use crate::shims::sys::init_lazy_system_event;

/// Generic failure of a cut feature, the value nxkit returns (`0x2A2`).
const RES_FAIL: u32 = 0x2A2;

static PURCHASED_EVENT: SpinLock<Option<Box<[u8; 64]>>> = SpinLock::new_ranked(None, "PURCHASED_EVENT", 35);
static PURCHASED_ADDR: AtomicU64 = AtomicU64::new(0);

/// The shop applet pages: they log and return.
const PAGE_SYMS: &[&str] = &[
    "_ZN2nn2ec24ShowShopAddOnContentListEv",
    "_ZN2nn2ec24ShowShopAddOnContentListENS_13ApplicationIdE",
    "_ZN2nn2ec24ShowShopAddOnContentListENS_13ApplicationIdERKNS_7account10UserHandleE",
    "_ZN2nn2ec24ShowShopAddOnContentListERKNS_7account10UserHandleE",
    "_ZN2nn2ec30ShowShopApplicationInformationEv",
    "_ZN2nn2ec30ShowShopApplicationInformationERKNS_7account10UserHandleE",
    "_ZN2nn2ec30ShowShopApplicationInformationENS_13ApplicationIdE",
    "_ZN2nn2ec30ShowShopApplicationInformationENS_13ApplicationIdERKNS_7account10UserHandleE",
    "_ZN2nn2ec40ShowShopApplicationInformationForUpgradeENS0_14UpgradeEditionE",
    "_ZN2nn2ec40ShowShopApplicationInformationForUpgradeENS0_14UpgradeEditionERKNS_7account10UserHandleE",
    "_ZN2nn2ec28ShowShopConsumableItemDetailERKNS0_12ConsumableIdENS0_5NsUidE",
    "_ZN2nn2ec28ShowShopConsumableItemDetailERKNS0_12ConsumableIdENS0_5NsUidERKNS_7account10UserHandleE",
    "_ZN2nn2ec28ShowShopConsumableItemDetailENS_13ApplicationIdERKNS0_12ConsumableIdENS0_5NsUidE",
    "_ZN2nn2ec28ShowShopConsumableItemDetailENS_13ApplicationIdERKNS0_12ConsumableIdENS0_5NsUidERKNS_7account10UserHandleE",
    "_ZN2nn2ec26ShowShopConsumableItemListEv",
    "_ZN2nn2ec26ShowShopConsumableItemListERKNS_7account10UserHandleE",
    "_ZN2nn2ec26ShowShopConsumableItemListENS_13ApplicationIdE",
    "_ZN2nn2ec26ShowShopConsumableItemListENS_13ApplicationIdERKNS_7account10UserHandleE",
    "_ZN2nn2ec22ShowShopEnterCodeSceneEv",
    "_ZN2nn2ec22ShowShopEnterCodeSceneERKNS_7account10UserHandleE",
    "_ZN2nn2ec22ShowShopProductDetailsENS0_5NsUidE",
    "_ZN2nn2ec22ShowShopProductDetailsENS0_5NsUidERKNS_7account10UserHandleE",
    "_ZN2nn2ec19ShowShopProductListEPKNS0_5NsUidEiPKc",
    "_ZN2nn2ec19ShowShopProductListEPKNS0_5NsUidEiPKcRKNS_7account10UserHandleE",
    "_ZN2nn2ec27ShowShopSubscriptionDetailsERKNS0_8CourseIdENS0_5NsUidERKNS_7account10UserHandleE",
    "_ZN2nn2ec24ShowShopSubscriptionListEv",
    "_ZN2nn2ec24ShowShopSubscriptionListERKNS_7account10UserHandleE",
    "_ZN2nn2ec24ShowShopSubscriptionListENS_13ApplicationIdE",
    "_ZN2nn2ec24ShowShopSubscriptionListENS_13ApplicationIdERKNS_7account10UserHandleE",
    "_ZN2nn2ec24ShowShopSubscriptionListENS_13ApplicationIdERKNS0_8CourseIdE",
    "_ZN2nn2ec24ShowShopSubscriptionListENS_13ApplicationIdERKNS0_8CourseIdERKNS_7account10UserHandleE",
    "_ZN2nn2ec24ShowShopSubscriptionListERKNS0_8CourseIdE",
    "_ZN2nn2ec24ShowShopSubscriptionListERKNS0_8CourseIdERKNS_7account10UserHandleE",
];

/// Calls with nothing to do.
const NOTHING_SYMS: &[&str] = &[
    "_ZN2nn2ec24InitializePurchasedEventEv",
    "_ZN2nn2ec27InitializeAllPurchasedEventEv",
    "_ZN2nn2ec27InitializeAllPurchasedEventERKNS_13ApplicationIdE",
    "_ZN2nn2ec22FinalizePurchasedEventEv",
    "_ZN2nn2ec31FinalizeForShopServiceAccessorsEv",
    "_ZN2nn2ec19ShopServiceAccessorC1Ev",
    "_ZN2nn2ec19ShopServiceAccessorD1Ev",
    "_ZN2nn2ec19ShopServiceAccessor13AsyncResponseC1Ev",
    "_ZN2nn2ec19ShopServiceAccessor13AsyncResponseD1Ev",
    "_ZN2nn2ec19ShopServiceAccessor13AsyncResponse6CancelEv",
];

/// Calls that answer 0: `RES_OK` for the setup, `false` for "an item was popped".
const ZERO_SYMS: &[&str] = &[
    "_ZN2nn2ec20PopPurchasedItemInfoEPNS0_17PurchasedItemInfoE",
    "_ZN2nn2ec20PopPurchasedItemInfoEPNS0_27PurchasedItemInfoForPrivateE",
    "_ZN2nn2ec33InitializeForShopServiceAccessorsEPvm",
];

/// The accessor never initializes, so its requests and their data fail.
const FAIL_SYMS: &[&str] = &[
    "_ZN2nn2ec19ShopServiceAccessor10InitializeERKNS0_11ShopServiceE",
    "_ZN2nn2ec19ShopServiceAccessor7RequestEPNS1_13AsyncResponseERKNS_7account3UidENS0_11ShopService6MethodEPKcRKNS1_8PostDataENS_8TimeSpanE",
    "_ZN2nn2ec19ShopServiceAccessor13AsyncResponse3GetEPvm",
];

unsafe extern "C" fn ec_page() {
    log_rust(format_args!("nn::ec::ShowShop*: Kanso has no shop; the page closes at once"));
}

unsafe extern "C" fn ec_nothing() {}

unsafe extern "C" fn ec_zero() -> u64 {
    0
}

unsafe extern "C" fn ec_fail() -> u32 {
    RES_FAIL
}

/// `AsyncResponse::TryWait()`: complete at once.
unsafe extern "C" fn ec_one() -> bool {
    true
}

/// `AsyncResponse::GetSize(unsigned long*)`: no data.
unsafe extern "C" fn ec_response_size(_this: *mut u8, n: *mut u64) -> u32 {
    if !n.is_null() {
        *n = 0;
    }
    RES_FAIL
}

/// `GetPurchasedEvent()`: the event of the empty queue, never signalled.
unsafe extern "C" fn ec_purchased_event() -> *mut core::ffi::c_void {
    init_lazy_system_event(&PURCHASED_EVENT, &PURCHASED_ADDR)
}

pub fn register_shop(linker: &mut Linker) {
    let mut reg = |sym: &str, addr: usize| linker.register_shim(sym, addr);
    for sym in PAGE_SYMS {
        reg(sym, ec_page as *const () as usize);
    }
    for sym in NOTHING_SYMS {
        reg(sym, ec_nothing as *const () as usize);
    }
    for sym in ZERO_SYMS {
        reg(sym, ec_zero as *const () as usize);
    }
    for sym in FAIL_SYMS {
        reg(sym, ec_fail as *const () as usize);
    }
    reg("_ZN2nn2ec19ShopServiceAccessor13AsyncResponse7TryWaitEv", ec_one as *const () as usize);
    reg("_ZNK2nn2ec19ShopServiceAccessor13AsyncResponse12GetErrorCodeEv", ec_zero as *const () as usize);
    reg("_ZN2nn2ec19ShopServiceAccessor13AsyncResponse7GetSizeEPm", ec_response_size as *const () as usize);
    reg("_ZN2nn2ec17GetPurchasedEventEv", ec_purchased_event as *const () as usize);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The SDK's `nn::ec` reads its `nim:eca` service object through a null pointer when the session fails (Minecraft
    /// for Nintendo Switch, `InitializePurchasedEvent`, run 2026-12-10-minecraft16). Every `nn::ec` import Minecraft
    /// uses must be Kanso's.
    #[test]
    fn the_shop_imports_of_minecraft_are_taken_over() {
        let mut l = Linker::new();
        register_shop(&mut l);
        for sym in [
            "_ZN2nn2ec17GetPurchasedEventEv",
            "_ZN2nn2ec19ShopServiceAccessor10InitializeERKNS0_11ShopServiceE",
            "_ZN2nn2ec19ShopServiceAccessor13AsyncResponse3GetEPvm",
            "_ZN2nn2ec19ShopServiceAccessor13AsyncResponse7GetSizeEPm",
            "_ZN2nn2ec19ShopServiceAccessor13AsyncResponseC1Ev",
            "_ZN2nn2ec19ShopServiceAccessor13AsyncResponseD1Ev",
            "_ZN2nn2ec19ShopServiceAccessor7RequestEPNS1_13AsyncResponseERKNS_7account3UidENS0_11ShopService6MethodEPKcRKNS1_8PostDataENS_8TimeSpanE",
            "_ZN2nn2ec19ShopServiceAccessorC1Ev",
            "_ZN2nn2ec19ShopServiceAccessorD1Ev",
            "_ZN2nn2ec20PopPurchasedItemInfoEPNS0_17PurchasedItemInfoE",
            "_ZN2nn2ec22ShowShopProductDetailsENS0_5NsUidERKNS_7account10UserHandleE",
            "_ZN2nn2ec24InitializePurchasedEventEv",
            "_ZN2nn2ec26ShowShopConsumableItemListENS_13ApplicationIdERKNS_7account10UserHandleE",
            "_ZN2nn2ec27ShowShopSubscriptionDetailsERKNS0_8CourseIdENS0_5NsUidERKNS_7account10UserHandleE",
            "_ZN2nn2ec28ShowShopConsumableItemDetailENS_13ApplicationIdERKNS0_12ConsumableIdENS0_5NsUidERKNS_7account10UserHandleE",
            "_ZN2nn2ec31FinalizeForShopServiceAccessorsEv",
            "_ZN2nn2ec33InitializeForShopServiceAccessorsEPvm",
        ] {
            assert!(l.resolve_symbol(sym).1, "{sym}");
        }
        unsafe {
            assert_eq!(ec_zero(), 0);
            assert_eq!(ec_fail(), RES_FAIL);
            assert!(ec_one());
            let mut n = 9u64;
            assert_eq!(ec_response_size(core::ptr::null_mut(), &mut n), RES_FAIL);
            assert_eq!(n, 0);
        }
    }
}
