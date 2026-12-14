//! nn::friends, nn::pctl, nn::bcat and nn::ssl take-overs (see `crate::shim_audit` and `cargo run -p xtask -- shim-audit`).
//!
//! Kanso makes `Initialize` of these libraries a no-op (`shims/sys.rs`), so their SDK clients
//! are never set up and any other function of them that runs natively would talk to a
//! service session that does not exist. Kanso is offline: there are no friends, no presence,
//! no online play, no delivery cache and no SSL connections. The behaviour follows the
//! offline take-overs of nxkit (`nxkit-svc-system/src/sdk/friends.rs`,
//! `nxkit-svc-offline/src/sys/table.rs`) and nxnative (`dm/host/hle_friends.c`,
//! `hle_offline.c`, `hle_net.c`, `hle_misc.c`).
//!
//! Objects such as `friends::AsyncContext`, `NotificationQueue`, `UserPresence`,
//! `bcat::DeliveryCache*` and `ssl::Context`/`Connection` live in game memory with sizes the
//! SDK defines. Every method of them that a game imports is shimmed here, so the
//! constructors write nothing and the content of the objects is ignored. Only out-params that
//! the signature names (counts, flags, ids) are written.
//!
//! Deliberately left native: `nn::friends::Friend::Friend()` (`_ZN2nn7friends6FriendC1Ev`).
//! `Friend` is a value type whose getters are inline and read the object; its SDK constructor
//! only initialises the game's memory and needs no service (nxkit leaves the value-type
//! constructors native for the same reason).

use core::ffi::{c_char, c_int, c_void};
use core::sync::atomic::AtomicU64;

use alloc::boxed::Box;

use crate::elf_link::Linker;
use crate::ffi_switch::RES_OK;
use crate::prof::SpinLock;
use crate::shims::sys::init_lazy_system_event;

/// Generic failure of a cut feature, the value nxkit and nxnative both return (`0x2A2`).
const RES_FAIL: u32 = 0x2A2;

/// Imports of these libraries that stay native on purpose: value-type code
/// that only touches the object it is given, no service.
pub const NATIVE_OK: &[&str] = &[
    // nn::friends::Friend::Friend(): plain value object, accessors are inline.
    "_ZN2nn7friends6FriendC1Ev",
];

static FRIENDS_NOTIFY_EVENT: SpinLock<Option<Box<[u8; 64]>>> = SpinLock::new_ranked(None, "FRIENDS_NOTIFY_EVENT", 35);
static FRIENDS_NOTIFY_ADDR: AtomicU64 = AtomicU64::new(0);

#[inline]
unsafe fn put_i32(out: *mut i32, v: i32) {
    if !out.is_null() {
        *out = v;
    }
}

#[inline]
unsafe fn put_bool(out: *mut bool, v: bool) {
    if !out.is_null() {
        *out = v;
    }
}

#[inline]
unsafe fn put_u32(out: *mut u32, v: u32) {
    if !out.is_null() {
        *out = v;
    }
}

#[inline]
unsafe fn put_u64(out: *mut u64, v: u64) {
    if !out.is_null() {
        *out = v;
    }
}

// ---------------------------------------------------------------------------
// Shared shapes
// ---------------------------------------------------------------------------

/// Constructors, destructors and setters that need no session: nothing to do.
unsafe extern "C" fn online_nothing(_this: *mut c_void) {}

/// A call that succeeds offline without doing anything. Also used for methods whose SDK
/// return type may be `void`: `w0 = 0` is harmless there.
unsafe extern "C" fn online_ok() -> u32 {
    RES_OK
}

/// A call that needs the service (or an applet): fails at once with no side effect.
unsafe extern "C" fn online_fail() -> u32 {
    RES_FAIL
}

// ---------------------------------------------------------------------------
// nn::friends
// ---------------------------------------------------------------------------

/// `SetAllocator(alloc, free)`: no session is created, the allocator is ignored.
unsafe extern "C" fn shim_friends_SetAllocator(_alloc: *const c_void, _free: *const c_void) {}

/// `AsyncContext::HasDone(bool*)`: always done, success.
unsafe extern "C" fn shim_friends_AsyncContext_HasDone(_this: *mut c_void, done: *mut bool) -> u32 {
    put_bool(done, true);
    RES_OK
}

/// `GetFriendList(int*, Friend*|NetworkServiceAccountId*, [Uid const&,] int, int, FriendFilter const&)`:
/// the list is empty and the call fails. The count is the first argument in every overload.
unsafe extern "C" fn shim_friends_GetFriendList(count: *mut i32) -> u32 {
    put_i32(count, 0);
    RES_FAIL
}

/// `GetBlockedUserList(int*, NetworkServiceAccountId*, int, int)` (SDK 4, no `Uid`): empty and
/// successful (Dark Souls Remastered turns a failure into an error applet).
unsafe extern "C" fn shim_friends_GetBlockedUserList(
    count: *mut i32,
    _out: *mut c_void,
    _offset: c_int,
    _n: c_int,
) -> u32 {
    put_i32(count, 0);
    RES_OK
}

/// `GetBlockedUserList(int*, NetworkServiceAccountId*, Uid const&, int, int)`: empty, the call fails.
unsafe extern "C" fn shim_friends_GetBlockedUserListUid(
    count: *mut i32,
    _out: *mut c_void,
    _uid: *const c_void,
    _offset: c_int,
    _n: c_int,
) -> u32 {
    put_i32(count, 0);
    RES_FAIL
}

/// `Check{Friend,BlockedUser}ListAvailability(bool*[, Uid const&])`: not available, success.
unsafe extern "C" fn shim_friends_CheckListAvailability(out: *mut bool) -> u32 {
    put_bool(out, false);
    RES_OK
}

/// `NotificationQueue::GetSystemEvent()`: a `SystemEventType*` that never fires.
unsafe extern "C" fn shim_friends_NotificationQueue_GetSystemEvent(_this: *mut c_void) -> *mut c_void {
    init_lazy_system_event(&FRIENDS_NOTIFY_EVENT, &FRIENDS_NOTIFY_ADDR)
}

/// `TryPopFriendInvitationNotificationInfo(Uid*, u64*, void*, u64)`: there is no invitation.
unsafe extern "C" fn shim_friends_TryPopFriendInvitationNotificationInfo(
    _uid: *mut c_void,
    _size: *mut u64,
    _buf: *mut c_void,
    _buf_size: u64,
) -> bool {
    false
}

// ---------------------------------------------------------------------------
// nn::pctl
// ---------------------------------------------------------------------------

/// `TryBeginFreeCommunication(bool show_ui)`: communication with others is never allowed.
unsafe extern "C" fn shim_pctl_TryBeginFreeCommunication(_show_ui: bool) -> bool {
    false
}

unsafe extern "C" fn shim_pctl_IsFreeCommunicationAvailable() -> bool {
    false
}

unsafe extern "C" fn shim_pctl_CheckFreeCommunicationPermission(_is_dialog_required: bool) -> bool {
    false
}

// ---------------------------------------------------------------------------
// nn::bcat
// ---------------------------------------------------------------------------

/// `UnmountDeliveryCacheStorage()`: nothing was mounted.
unsafe extern "C" fn shim_bcat_UnmountDeliveryCacheStorage() {}

/// `EnumerateDeliveryCacheDirectory(int*, DirectoryName*, int)`: no directories, fails
/// (the storage cannot be mounted).
unsafe extern "C" fn shim_bcat_EnumerateDeliveryCacheDirectory(count: *mut i32, _out: *mut c_void, _n: c_int) -> u32 {
    put_i32(count, 0);
    RES_FAIL
}

/// `DeliveryCacheFile::Read(u64* read, i64 offset, void*, u64)`: nothing read, fails.
unsafe extern "C" fn shim_bcat_DeliveryCacheFile_Read(
    _this: *mut c_void,
    out_read: *mut u64,
    _offset: i64,
    _buf: *mut c_void,
    _size: u64,
) -> u32 {
    put_u64(out_read, 0);
    RES_FAIL
}

/// `DeliveryCacheFile::GetSize()`: no file is open, size 0.
unsafe extern "C" fn shim_bcat_DeliveryCacheFile_GetSize(_this: *mut c_void) -> i64 {
    0
}

/// `nn::bcat::Digest`: 16-byte MD5 digest returned in registers `x0`/`x1`.
#[repr(C)]
struct BcatDigest {
    value: [u64; 2],
}

/// `DeliveryCacheFile::GetDigest()`: no file is open; returns a zero 16-byte digest in x0/x1.
unsafe extern "C" fn shim_bcat_DeliveryCacheFile_GetDigest(_this: *mut c_void) -> BcatDigest {
    BcatDigest { value: [0, 0] }
}

/// `DeliveryCacheDirectory::Read(int*, DeliveryCacheDirectoryEntry*, int)`: no entries, fails.
unsafe extern "C" fn shim_bcat_DeliveryCacheDirectory_Read(
    _this: *mut c_void,
    count: *mut i32,
    _out: *mut c_void,
    _n: c_int,
) -> u32 {
    put_i32(count, 0);
    RES_FAIL
}

/// `DeliveryCacheDirectory::GetCount()`: no directory is open, 0 entries.
unsafe extern "C" fn shim_bcat_DeliveryCacheDirectory_GetCount(_this: *mut c_void) -> c_int {
    0
}

// ---------------------------------------------------------------------------
// nn::ssl
// ---------------------------------------------------------------------------

/// `Context::Import{ServerPki,ClientPki,Crl}(u64* id, ...)`: no certificate store, id 0, fails.
unsafe extern "C" fn shim_ssl_Context_ImportFail(_this: *mut c_void, id: *mut u64) -> u32 {
    put_u64(id, 0);
    RES_FAIL
}

/// `Connection::GetVerifyCertErrors(Result*, u32* count, u32* total, u32 max)`: no connection
/// was made, so there are no errors to list; the call fails like every `Connection` call.
unsafe extern "C" fn shim_ssl_Connection_GetVerifyCertErrors(
    _this: *mut c_void,
    _results: *mut u32,
    count: *mut u32,
    total: *mut u32,
    _max: u32,
) -> u32 {
    put_u32(count, 0);
    put_u32(total, 0);
    RES_FAIL
}

/// `Connection::SetServerCertBuffer(char*, u32)`: no connection exists, fails.
unsafe extern "C" fn shim_ssl_Connection_SetServerCertBuffer(_this: *mut c_void, _buf: *mut c_char, _size: u32) -> u32 {
    RES_FAIL
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// Symbols that succeed offline without doing anything.
const OK_SYMS: &[&str] = &[
    // friends: AsyncContext::Cancel — nothing is pending.
    "_ZN2nn7friends12AsyncContext6CancelEv",
    // friends: the user's own presence is accepted and not published (nxnative; nxkit fails these,
    // but a failure can stop a game's startup, see nxnative services.md).
    "_ZN2nn7friends12UserPresence10InitializeERKNS_7account3UidE",
    "_ZN2nn7friends12UserPresence10InitializeEv",
    "_ZN2nn7friends12UserPresence14SetDescriptionEPKc",
    "_ZN2nn7friends12UserPresence6CommitEv",
    "_ZN2nn7friends12UserPresence5ClearEv",
    "_ZN2nn7friends12UserPresence28DeclareOpenOnlinePlaySessionEv",
    "_ZN2nn7friends12UserPresence29DeclareCloseOnlinePlaySessionEv",
    // friends: NotificationQueue::Clear / Finalize — the queue is empty, no session.
    "_ZN2nn7friends17NotificationQueue5ClearEv",
    "_ZN2nn7friends17NotificationQueue8FinalizeEv",
    // ssl: Context::Create — a context of the local ssl service, connects to nothing.
    "_ZN2nn3ssl7Context6CreateENS1_10SslVersionE",
];

/// Symbols that need the service or an applet and fail at once.
const FAIL_SYMS: &[&str] = &[
    // friends: async requests fail immediately, so the game never waits on its AsyncContext.
    "_ZN2nn7friends12AsyncContext14GetSystemEventEPNS_2os11SystemEventE",
    "_ZN2nn7friends25EnsureFriendListAvailableEPNS0_12AsyncContextE",
    "_ZN2nn7friends25EnsureFriendListAvailableEPNS0_12AsyncContextERKNS_7account3UidE",
    "_ZN2nn7friends30EnsureBlockedUserListAvailableEPNS0_12AsyncContextE",
    "_ZN2nn7friends30EnsureBlockedUserListAvailableEPNS0_12AsyncContextERKNS_7account3UidE",
    "_ZN2nn7friends14GetProfileListEPNS0_12AsyncContextEPNS0_7ProfileEPKNS_7account23NetworkServiceAccountIdEi",
    "_ZN2nn7friends14GetProfileListEPNS0_12AsyncContextEPNS0_7ProfileERKNS_7account3UidEPKNS5_23NetworkServiceAccountIdEi",
    "_ZN2nn7friends16UpdateFriendInfoEPNS0_6FriendEPKNS_7account23NetworkServiceAccountIdEi",
    "_ZN2nn7friends16UpdateFriendInfoEPNS0_6FriendERKNS_7account3UidEPKNS3_23NetworkServiceAccountIdEi",
    "_ZN2nn7friends6Friend6UpdateEv",
    // friends: play history.
    "_ZN2nn7friends14AddPlayHistoryERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameES6_",
    "_ZN2nn7friends14AddPlayHistoryERKNS_7account3UidERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameESA_",
    "_ZN2nn7friends29GetPlayHistoryRegistrationKeyEPNS0_26PlayHistoryRegistrationKeyEb",
    "_ZN2nn7friends29GetPlayHistoryRegistrationKeyEPNS0_26PlayHistoryRegistrationKeyERKNS_7account3UidEb",
    // friends: notification queue cannot be opened and is always empty.
    "_ZN2nn7friends17NotificationQueue10InitializeEv",
    "_ZN2nn7friends17NotificationQueue10InitializeERKNS_7account3UidE",
    "_ZN2nn7friends17NotificationQueue3PopEPNS0_16NotificationInfoE",
    // friends: online play sessions are unavailable.
    "_ZN2nn7friends28DeclareOpenOnlinePlaySessionEv",
    "_ZN2nn7friends28DeclareOpenOnlinePlaySessionERKNS_7account3UidE",
    "_ZN2nn7friends29DeclareCloseOnlinePlaySessionEv",
    "_ZN2nn7friends29DeclareCloseOnlinePlaySessionERKNS_7account3UidE",
    // friends: invitations and the friend applets (no applet proxy).
    "_ZN2nn7friends21StartFriendInvitationERKNS_7account3UidEiRKNS0_35FriendInvitationGameModeDescriptionEPKvm",
    "_ZN2nn7friends28StartSendingFriendInvitationERKNS_7account3UidEPKNS1_23NetworkServiceAccountIdEiRKNS0_35FriendInvitationGameModeDescriptionEPKvm",
    "_ZN2nn7friends14ShowFriendListERKNS_7account3UidE",
    "_ZN2nn7friends19ShowBlockedUserListERKNS_7account3UidE",
    "_ZN2nn7friends29ShowReceivedFriendRequestListERKNS_7account3UidE",
    "_ZN2nn7friends33ShowMethodsOfSendingFriendRequestERKNS_7account3UidE",
    "_ZN2nn7friends18ShowUserDetailInfoERKNS_7account3UidERKNS1_23NetworkServiceAccountIdERKNS0_15InAppScreenNameESA_",
    "_ZN2nn7friends23StartFacedFriendRequestERKNS_7account3UidE",
    "_ZN2nn7friends25StartSendingFriendRequestERKNS_7account3UidERKNS1_23NetworkServiceAccountIdERKNS0_15InAppScreenNameESA_",
    // bcat: no delivery data; the storage cannot be mounted and nothing can be synced or opened.
    "_ZN2nn4bcat25MountDeliveryCacheStorageEv",
    "_ZN2nn4bcat24RequestSyncDeliveryCacheEPNS0_21DeliveryCacheProgressE",
    "_ZN2nn4bcat17DeliveryCacheFile4OpenERKNS0_13DirectoryNameERKNS0_8FileNameE",
    "_ZN2nn4bcat17DeliveryCacheFile4OpenEPKc",
    "_ZN2nn4bcat22DeliveryCacheDirectory4OpenERKNS0_13DirectoryNameE",
    "_ZN2nn4bcat22DeliveryCacheDirectory4OpenEPKc",
    // ssl: offline, no Connection exists.
    "_ZN2nn3ssl10Connection19SetSessionCacheModeENS1_16SessionCacheModeE",
];

/// Constructors, destructors and void methods that need no session.
const NOTHING_SYMS: &[&str] = &[
    "_ZN2nn7friends12AsyncContextC1Ev",
    "_ZN2nn7friends12AsyncContextD1Ev",
    "_ZN2nn7friends12UserPresenceC1Ev",
    "_ZN2nn7friends17NotificationQueueC1Ev",
    "_ZN2nn7friends17NotificationQueueD1Ev",
    "_ZN2nn4bcat17DeliveryCacheFileC1Ev",
    "_ZN2nn4bcat17DeliveryCacheFileD1Ev",
    "_ZN2nn4bcat17DeliveryCacheFile5CloseEv",
    "_ZN2nn4bcat22DeliveryCacheDirectoryC1Ev",
    "_ZN2nn4bcat22DeliveryCacheDirectoryD1Ev",
    "_ZN2nn4bcat22DeliveryCacheDirectory5CloseEv",
    "_ZN2nn4bcat21DeliveryCacheProgressC1Ev",
    "_ZN2nn4bcat21DeliveryCacheProgressD1Ev",
    // No sync was ever started (RequestSyncDeliveryCache fails), so there is nothing to update.
    "_ZN2nn4bcat21DeliveryCacheProgress6UpdateEv",
];

pub fn register_online(linker: &mut Linker) {
    let mut reg = |sym: &str, addr: usize| {
        linker.register_shim(sym, addr);
    };

    for sym in OK_SYMS {
        reg(sym, online_ok as *const () as usize);
    }
    for sym in FAIL_SYMS {
        reg(sym, online_fail as *const () as usize);
    }
    for sym in NOTHING_SYMS {
        reg(sym, online_nothing as *const () as usize);
    }

    // nn::friends
    reg("_ZN2nn7friends12SetAllocatorEPFPvmEPFvS1_mE", shim_friends_SetAllocator as *const () as usize);
    reg("_ZN2nn7friends12AsyncContext7HasDoneEPb", shim_friends_AsyncContext_HasDone as *const () as usize);
    reg(
        "_ZN2nn7friends13GetFriendListEPiPNS0_6FriendEiiRKNS0_12FriendFilterE",
        shim_friends_GetFriendList as *const () as usize,
    );
    reg(
        "_ZN2nn7friends13GetFriendListEPiPNS0_6FriendERKNS_7account3UidEiiRKNS0_12FriendFilterE",
        shim_friends_GetFriendList as *const () as usize,
    );
    reg(
        "_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdEiiRKNS0_12FriendFilterE",
        shim_friends_GetFriendList as *const () as usize,
    );
    reg(
        "_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEiiRKNS0_12FriendFilterE",
        shim_friends_GetFriendList as *const () as usize,
    );
    reg(
        "_ZN2nn7friends18GetBlockedUserListEPiPNS_7account23NetworkServiceAccountIdEii",
        shim_friends_GetBlockedUserList as *const () as usize,
    );
    reg(
        "_ZN2nn7friends18GetBlockedUserListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEii",
        shim_friends_GetBlockedUserListUid as *const () as usize,
    );
    reg("_ZN2nn7friends27CheckFriendListAvailabilityEPb", shim_friends_CheckListAvailability as *const () as usize);
    reg(
        "_ZN2nn7friends27CheckFriendListAvailabilityEPbRKNS_7account3UidE",
        shim_friends_CheckListAvailability as *const () as usize,
    );
    reg(
        "_ZN2nn7friends32CheckBlockedUserListAvailabilityEPb",
        shim_friends_CheckListAvailability as *const () as usize,
    );
    reg(
        "_ZN2nn7friends32CheckBlockedUserListAvailabilityEPbRKNS_7account3UidE",
        shim_friends_CheckListAvailability as *const () as usize,
    );
    reg(
        "_ZN2nn7friends17NotificationQueue14GetSystemEventEv",
        shim_friends_NotificationQueue_GetSystemEvent as *const () as usize,
    );
    reg(
        "_ZN2nn7friends38TryPopFriendInvitationNotificationInfoEPNS_7account3UidEPmPvm",
        shim_friends_TryPopFriendInvitationNotificationInfo as *const () as usize,
    );

    // nn::pctl
    reg("_ZN2nn4pctl25TryBeginFreeCommunicationEb", shim_pctl_TryBeginFreeCommunication as *const () as usize);
    reg("_ZN2nn4pctl28IsFreeCommunicationAvailableEv", shim_pctl_IsFreeCommunicationAvailable as *const () as usize);
    reg(
        "_ZN2nn4pctl32CheckFreeCommunicationPermissionEb",
        shim_pctl_CheckFreeCommunicationPermission as *const () as usize,
    );

    // nn::bcat
    reg("_ZN2nn4bcat27UnmountDeliveryCacheStorageEv", shim_bcat_UnmountDeliveryCacheStorage as *const () as usize);
    reg(
        "_ZN2nn4bcat31EnumerateDeliveryCacheDirectoryEPiPNS0_13DirectoryNameEi",
        shim_bcat_EnumerateDeliveryCacheDirectory as *const () as usize,
    );
    reg("_ZN2nn4bcat17DeliveryCacheFile4ReadEPmlPvm", shim_bcat_DeliveryCacheFile_Read as *const () as usize);
    reg("_ZN2nn4bcat17DeliveryCacheFile7GetSizeEv", shim_bcat_DeliveryCacheFile_GetSize as *const () as usize);
    reg("_ZN2nn4bcat17DeliveryCacheFile9GetDigestEv", shim_bcat_DeliveryCacheFile_GetDigest as *const () as usize);
    reg(
        "_ZN2nn4bcat22DeliveryCacheDirectory4ReadEPiPNS0_27DeliveryCacheDirectoryEntryEi",
        shim_bcat_DeliveryCacheDirectory_Read as *const () as usize,
    );
    reg(
        "_ZN2nn4bcat22DeliveryCacheDirectory8GetCountEv",
        shim_bcat_DeliveryCacheDirectory_GetCount as *const () as usize,
    );

    // nn::ssl
    reg(
        "_ZN2nn3ssl7Context15ImportServerPkiEPmPKcjNS0_17CertificateFormatE",
        shim_ssl_Context_ImportFail as *const () as usize,
    );
    reg("_ZN2nn3ssl7Context15ImportClientPkiEPmPKcS4_jj", shim_ssl_Context_ImportFail as *const () as usize);
    reg("_ZN2nn3ssl7Context9ImportCrlEPmPKcj", shim_ssl_Context_ImportFail as *const () as usize);
    reg(
        "_ZN2nn3ssl10Connection19GetVerifyCertErrorsEPNS_6ResultEPjS4_j",
        shim_ssl_Connection_GetVerifyCertErrors as *const () as usize,
    );
    reg(
        "_ZN2nn3ssl10Connection19SetServerCertBufferEPcj",
        shim_ssl_Connection_SetServerCertBuffer as *const () as usize,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every suspect `nn::friends`/`pctl`/`bcat`/`ssl` import of `build/shim-audit.md`
    /// (except `Friend::Friend()`, left native on purpose).
    const ALL: &[&str] = &[
        "_ZN2nn3ssl10Connection19GetVerifyCertErrorsEPNS_6ResultEPjS4_j",
        "_ZN2nn3ssl10Connection19SetServerCertBufferEPcj",
        "_ZN2nn3ssl10Connection19SetSessionCacheModeENS1_16SessionCacheModeE",
        "_ZN2nn3ssl7Context15ImportClientPkiEPmPKcS4_jj",
        "_ZN2nn3ssl7Context15ImportServerPkiEPmPKcjNS0_17CertificateFormatE",
        "_ZN2nn3ssl7Context6CreateENS1_10SslVersionE",
        "_ZN2nn3ssl7Context9ImportCrlEPmPKcj",
        "_ZN2nn4bcat17DeliveryCacheFile4OpenERKNS0_13DirectoryNameERKNS0_8FileNameE",
        "_ZN2nn4bcat17DeliveryCacheFile4OpenEPKc",
        "_ZN2nn4bcat17DeliveryCacheFile4ReadEPmlPvm",
        "_ZN2nn4bcat17DeliveryCacheFile5CloseEv",
        "_ZN2nn4bcat17DeliveryCacheFile7GetSizeEv",
        "_ZN2nn4bcat17DeliveryCacheFile9GetDigestEv",
        "_ZN2nn4bcat17DeliveryCacheFileC1Ev",
        "_ZN2nn4bcat17DeliveryCacheFileD1Ev",
        "_ZN2nn4bcat21DeliveryCacheProgress6UpdateEv",
        "_ZN2nn4bcat21DeliveryCacheProgressC1Ev",
        "_ZN2nn4bcat21DeliveryCacheProgressD1Ev",
        "_ZN2nn4bcat22DeliveryCacheDirectory4OpenERKNS0_13DirectoryNameE",
        "_ZN2nn4bcat22DeliveryCacheDirectory4OpenEPKc",
        "_ZN2nn4bcat22DeliveryCacheDirectory4ReadEPiPNS0_27DeliveryCacheDirectoryEntryEi",
        "_ZN2nn4bcat22DeliveryCacheDirectory5CloseEv",
        "_ZN2nn4bcat22DeliveryCacheDirectory8GetCountEv",
        "_ZN2nn4bcat22DeliveryCacheDirectoryC1Ev",
        "_ZN2nn4bcat22DeliveryCacheDirectoryD1Ev",
        "_ZN2nn4bcat24RequestSyncDeliveryCacheEPNS0_21DeliveryCacheProgressE",
        "_ZN2nn4bcat25MountDeliveryCacheStorageEv",
        "_ZN2nn4bcat27UnmountDeliveryCacheStorageEv",
        "_ZN2nn4bcat31EnumerateDeliveryCacheDirectoryEPiPNS0_13DirectoryNameEi",
        "_ZN2nn4pctl25TryBeginFreeCommunicationEb",
        "_ZN2nn7friends12AsyncContext14GetSystemEventEPNS_2os11SystemEventE",
        "_ZN2nn7friends12AsyncContext6CancelEv",
        "_ZN2nn7friends12AsyncContext7HasDoneEPb",
        "_ZN2nn7friends12AsyncContextC1Ev",
        "_ZN2nn7friends12AsyncContextD1Ev",
        "_ZN2nn7friends12SetAllocatorEPFPvmEPFvS1_mE",
        "_ZN2nn7friends12UserPresence10InitializeERKNS_7account3UidE",
        "_ZN2nn7friends12UserPresence10InitializeEv",
        "_ZN2nn7friends12UserPresence14SetDescriptionEPKc",
        "_ZN2nn7friends12UserPresence28DeclareOpenOnlinePlaySessionEv",
        "_ZN2nn7friends12UserPresence29DeclareCloseOnlinePlaySessionEv",
        "_ZN2nn7friends12UserPresence5ClearEv",
        "_ZN2nn7friends12UserPresence6CommitEv",
        "_ZN2nn7friends12UserPresenceC1Ev",
        "_ZN2nn7friends13GetFriendListEPiPNS0_6FriendERKNS_7account3UidEiiRKNS0_12FriendFilterE",
        "_ZN2nn7friends13GetFriendListEPiPNS0_6FriendEiiRKNS0_12FriendFilterE",
        "_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEiiRKNS0_12FriendFilterE",
        "_ZN2nn7friends13GetFriendListEPiPNS_7account23NetworkServiceAccountIdEiiRKNS0_12FriendFilterE",
        "_ZN2nn7friends14AddPlayHistoryERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameES6_",
        "_ZN2nn7friends14AddPlayHistoryERKNS_7account3UidERKNS0_26PlayHistoryRegistrationKeyERKNS0_15InAppScreenNameESA_",
        "_ZN2nn7friends14GetProfileListEPNS0_12AsyncContextEPNS0_7ProfileEPKNS_7account23NetworkServiceAccountIdEi",
        "_ZN2nn7friends14GetProfileListEPNS0_12AsyncContextEPNS0_7ProfileERKNS_7account3UidEPKNS5_23NetworkServiceAccountIdEi",
        "_ZN2nn7friends14ShowFriendListERKNS_7account3UidE",
        "_ZN2nn7friends16UpdateFriendInfoEPNS0_6FriendEPKNS_7account23NetworkServiceAccountIdEi",
        "_ZN2nn7friends16UpdateFriendInfoEPNS0_6FriendERKNS_7account3UidEPKNS3_23NetworkServiceAccountIdEi",
        "_ZN2nn7friends17NotificationQueue10InitializeERKNS_7account3UidE",
        "_ZN2nn7friends17NotificationQueue10InitializeEv",
        "_ZN2nn7friends17NotificationQueue14GetSystemEventEv",
        "_ZN2nn7friends17NotificationQueue3PopEPNS0_16NotificationInfoE",
        "_ZN2nn7friends17NotificationQueue5ClearEv",
        "_ZN2nn7friends17NotificationQueue8FinalizeEv",
        "_ZN2nn7friends17NotificationQueueC1Ev",
        "_ZN2nn7friends17NotificationQueueD1Ev",
        "_ZN2nn7friends18GetBlockedUserListEPiPNS_7account23NetworkServiceAccountIdERKNS2_3UidEii",
        "_ZN2nn7friends18GetBlockedUserListEPiPNS_7account23NetworkServiceAccountIdEii",
        "_ZN2nn7friends18ShowUserDetailInfoERKNS_7account3UidERKNS1_23NetworkServiceAccountIdERKNS0_15InAppScreenNameESA_",
        "_ZN2nn7friends19ShowBlockedUserListERKNS_7account3UidE",
        "_ZN2nn7friends21StartFriendInvitationERKNS_7account3UidEiRKNS0_35FriendInvitationGameModeDescriptionEPKvm",
        "_ZN2nn7friends23StartFacedFriendRequestERKNS_7account3UidE",
        "_ZN2nn7friends25EnsureFriendListAvailableEPNS0_12AsyncContextE",
        "_ZN2nn7friends25EnsureFriendListAvailableEPNS0_12AsyncContextERKNS_7account3UidE",
        "_ZN2nn7friends25StartSendingFriendRequestERKNS_7account3UidERKNS1_23NetworkServiceAccountIdERKNS0_15InAppScreenNameESA_",
        "_ZN2nn7friends27CheckFriendListAvailabilityEPb",
        "_ZN2nn7friends27CheckFriendListAvailabilityEPbRKNS_7account3UidE",
        "_ZN2nn7friends28DeclareOpenOnlinePlaySessionERKNS_7account3UidE",
        "_ZN2nn7friends28DeclareOpenOnlinePlaySessionEv",
        "_ZN2nn7friends28StartSendingFriendInvitationERKNS_7account3UidEPKNS1_23NetworkServiceAccountIdEiRKNS0_35FriendInvitationGameModeDescriptionEPKvm",
        "_ZN2nn7friends29DeclareCloseOnlinePlaySessionERKNS_7account3UidE",
        "_ZN2nn7friends29DeclareCloseOnlinePlaySessionEv",
        "_ZN2nn7friends29GetPlayHistoryRegistrationKeyEPNS0_26PlayHistoryRegistrationKeyERKNS_7account3UidEb",
        "_ZN2nn7friends29GetPlayHistoryRegistrationKeyEPNS0_26PlayHistoryRegistrationKeyEb",
        "_ZN2nn7friends29ShowReceivedFriendRequestListERKNS_7account3UidE",
        "_ZN2nn7friends30EnsureBlockedUserListAvailableEPNS0_12AsyncContextE",
        "_ZN2nn7friends30EnsureBlockedUserListAvailableEPNS0_12AsyncContextERKNS_7account3UidE",
        "_ZN2nn7friends32CheckBlockedUserListAvailabilityEPb",
        "_ZN2nn7friends32CheckBlockedUserListAvailabilityEPbRKNS_7account3UidE",
        "_ZN2nn7friends33ShowMethodsOfSendingFriendRequestERKNS_7account3UidE",
        "_ZN2nn7friends38TryPopFriendInvitationNotificationInfoEPNS_7account3UidEPmPvm",
        "_ZN2nn7friends6Friend6UpdateEv",
    ];

    #[test]
    fn every_online_symbol_resolves_as_shim() {
        let mut linker = Linker::new();
        register_online(&mut linker);
        for sym in ALL {
            assert!(linker.resolve_symbol(sym).1, "missing shim {sym}");
        }
        assert!(!linker.resolve_symbol("_ZN2nn7friends6FriendC1Ev").1, "Friend::Friend() stays native");
        let count = OK_SYMS.len() + FAIL_SYMS.len() + NOTHING_SYMS.len() + 27;
        assert_eq!(count, ALL.len());
        assert_eq!(ALL.len(), 89);
    }

    #[test]
    fn online_symbols_do_not_overlap_sys() {
        let mut sys = Linker::new();
        crate::shims::sys::register_sys(&mut sys, false);
        for sym in ALL {
            assert!(!sys.resolve_symbol(sym).1, "{sym} already registered by sys.rs");
        }
    }

    #[test]
    fn friends_out_params() {
        unsafe {
            let mut count = 7i32;
            assert_eq!(shim_friends_GetFriendList(&mut count), RES_FAIL);
            assert_eq!(count, 0);

            count = 7;
            assert_eq!(shim_friends_GetBlockedUserList(&mut count, core::ptr::null_mut(), 0, 10), RES_OK);
            assert_eq!(count, 0);

            count = 7;
            let uid = [0u8; 16];
            assert_eq!(
                shim_friends_GetBlockedUserListUid(
                    &mut count,
                    core::ptr::null_mut(),
                    uid.as_ptr() as *const c_void,
                    0,
                    10
                ),
                RES_FAIL
            );
            assert_eq!(count, 0);

            let mut avail = true;
            assert_eq!(shim_friends_CheckListAvailability(&mut avail), RES_OK);
            assert!(!avail);

            let mut done = false;
            let mut ctx = [0u8; 16];
            assert_eq!(shim_friends_AsyncContext_HasDone(ctx.as_mut_ptr() as *mut c_void, &mut done), RES_OK);
            assert!(done);
            assert_eq!(ctx, [0u8; 16], "the context is not written");

            let mut size = 5u64;
            assert!(!shim_friends_TryPopFriendInvitationNotificationInfo(
                core::ptr::null_mut(),
                &mut size,
                core::ptr::null_mut(),
                0
            ));

            // Null out-params are tolerated.
            assert_eq!(shim_friends_GetFriendList(core::ptr::null_mut()), RES_FAIL);
            assert_eq!(shim_friends_CheckListAvailability(core::ptr::null_mut()), RES_OK);

            let e1 = shim_friends_NotificationQueue_GetSystemEvent(core::ptr::null_mut());
            let e2 = shim_friends_NotificationQueue_GetSystemEvent(core::ptr::null_mut());
            assert!(!e1.is_null());
            assert_eq!(e1, e2);
            assert!(!FRIENDS_NOTIFY_EVENT.is_locked());

            assert_eq!(online_ok(), RES_OK);
            assert_eq!(online_fail(), RES_FAIL);
        }
    }

    #[test]
    fn pctl_bcat_ssl_out_params() {
        unsafe {
            assert!(!shim_pctl_TryBeginFreeCommunication(true));
            assert!(!shim_pctl_TryBeginFreeCommunication(false));
            assert!(!shim_pctl_IsFreeCommunicationAvailable());
            assert!(!shim_pctl_CheckFreeCommunicationPermission(true));
            assert!(!shim_pctl_CheckFreeCommunicationPermission(false));

            let mut linker = Linker::new();
            register_online(&mut linker);
            for sym in
                ["_ZN2nn4pctl28IsFreeCommunicationAvailableEv", "_ZN2nn4pctl32CheckFreeCommunicationPermissionEb"]
            {
                assert!(linker.resolve_symbol(sym).1, "missing pctl shim {sym}");
            }

            let mut count = 3i32;
            assert_eq!(shim_bcat_EnumerateDeliveryCacheDirectory(&mut count, core::ptr::null_mut(), 8), RES_FAIL);
            assert_eq!(count, 0);

            let mut obj = [0u8; 16];
            let this = obj.as_mut_ptr() as *mut c_void;
            let mut read = 9u64;
            let mut buf = [0xAAu8; 8];
            assert_eq!(
                shim_bcat_DeliveryCacheFile_Read(this, &mut read, 0, buf.as_mut_ptr() as *mut c_void, 8),
                RES_FAIL
            );
            assert_eq!(read, 0);
            assert_eq!(buf, [0xAAu8; 8], "the buffer is not written");
            assert_eq!(shim_bcat_DeliveryCacheFile_GetSize(this), 0);
            assert_eq!(shim_bcat_DeliveryCacheFile_GetDigest(core::ptr::null_mut()).value, [0, 0]);

            count = 3;
            assert_eq!(shim_bcat_DeliveryCacheDirectory_Read(this, &mut count, core::ptr::null_mut(), 4), RES_FAIL);
            assert_eq!(count, 0);
            assert_eq!(shim_bcat_DeliveryCacheDirectory_GetCount(this), 0);
            online_nothing(this);
            assert_eq!(obj, [0u8; 16], "constructors write nothing");

            let mut id = 0xDEADu64;
            assert_eq!(shim_ssl_Context_ImportFail(this, &mut id), RES_FAIL);
            assert_eq!(id, 0);

            let mut results = [0x1234u32; 2];
            let mut n = 4u32;
            let mut total = 4u32;
            assert_eq!(
                shim_ssl_Connection_GetVerifyCertErrors(this, results.as_mut_ptr(), &mut n, &mut total, 2),
                RES_FAIL
            );
            assert_eq!((n, total), (0, 0));
            assert_eq!(results, [0x1234u32; 2]);

            let mut cert = [0 as c_char; 4];
            assert_eq!(shim_ssl_Connection_SetServerCertBuffer(this, cert.as_mut_ptr(), 4), RES_FAIL);
        }
    }
}
