//! nn::account, nn::aoc and save-data nn::fs take-overs (see `crate::shim_audit` and `cargo run -p xtask -- shim-audit`).
//!
//! Kanso shims `nn::account::Initialize`, `nn::aoc::Initialize` and `nn::fs::InitializeForApplication`, so
//! the SDK clients of these libraries are never connected: any other function of them that a game imports
//! would run SDK code against an uninitialised client. This file answers the remaining imports the same way
//! `sys.rs` (accounts, add-on content) and `fs.rs` (mounts, saves, file handles) already do:
//!
//! - One local user, the Uid of `cached_uid()` (logged as `uid=` by `kanso_shims_init`). A `UserHandle`
//!   holds that Uid in its first 16 bytes. The user exists, is qualified and is open.
//! - Kanso is offline: network-account and Nintendo Account calls fail with `RES_OFFLINE` (0x2A2, the
//!   generic failure nxkit and nxnative both use). Asynchronous contexts are always done, their completion
//!   event is signalled at once, and their result is that failure.
//! - Save data is the one directory of `fs.rs`: it exists for this game, has no size limit (256 MiB are
//!   reported, as nxkit and nxnative do) and is extended without work.
//!
//! Deliberately left to the SDK: `nn::account::AsyncContext::AsyncContext()` (C1) and
//! `nn::account::AsyncNetworkServiceLicenseInfoContext::AsyncNetworkServiceLicenseInfoContext()` (C1).
//! Both only write the object's vtable and zero its fields (the IPC object pointer at +0x18 among them;
//! checked in Pokemon Brilliant Diamond's sdk module) and touch no service. The vtable matters: a game that
//! deletes the context through its virtual destructor jumps through it (nxnative, "An account AsyncContext
//! needs its SDK constructor"), and Kanso cannot know the SDK's vtable address.

use alloc::vec::Vec;
use core::ffi::{c_char, c_int, c_void};
use core::sync::atomic::{AtomicI32, AtomicI64, Ordering};

use crate::elf_link::Linker;
use crate::ffi_switch::{AccountUid, RES_FS_INVALID_ARG, RES_OK};
use crate::shims::core::{kanso_shims_tls_enter, kanso_shims_tls_exit, log_rust};
use crate::shims::fs::{cstr_bytes, MountState, MOUNTS};
use crate::shims::{active_linker_with_mut, cached_uid, runtime_cfg_copy};

/// Generic failure of a cut (offline) feature, as nxkit (`RES_FAIL`) and nxnative (`RES_FAIL`) return it.
const RES_OFFLINE: u32 = 0x2A2;
/// `ResultCancelledByUser` of the account applet (module 124, description 1): the selector picked nobody.
/// Same value as `RES_ACCOUNT_NOT_AVAILABLE` in `sys.rs`, which Kanso returns for null out-pointers.
const RES_ACCOUNT_CANCELLED: u32 = 124 | 1 << 9;

/// Size Kanso reports for free space, save data and cache storage: the SD directory has no limit of its own.
const STORAGE_SIZE: i64 = 256 << 20;

/// `CacheStorageDataAndJournalSizeMax` (s64) and `CacheStorageIndexMax` (u16) in the game's NACP.
const NACP_CACHE_SIZE_MAX: usize = 0x3180;
const NACP_CACHE_INDEX_MAX: usize = 0x3188;
/// The cache storage limits of the game's NACP, for `GetCacheStorageMax` (0 without a NACP).
static CACHE_INDEX_MAX: AtomicI32 = AtomicI32::new(0);
static CACHE_SIZE_MAX: AtomicI64 = AtomicI64::new(0);

/// Takes the cache storage limits from the game's `control.nacp`. A NACP that is too short leaves them at 0.
pub fn set_cache_storage_max(nacp: &[u8]) {
    let size = nacp
        .get(NACP_CACHE_SIZE_MAX..NACP_CACHE_SIZE_MAX + 8)
        .and_then(|b| b.try_into().ok())
        .map_or(0, i64::from_le_bytes);
    let index = nacp
        .get(NACP_CACHE_INDEX_MAX..NACP_CACHE_INDEX_MAX + 2)
        .and_then(|b| b.try_into().ok())
        .map_or(0, u16::from_le_bytes);
    CACHE_SIZE_MAX.store(size, Ordering::Relaxed);
    CACHE_INDEX_MAX.store(i32::from(index), Ordering::Relaxed);
}

/// Imports of these libraries that stay native on purpose: the SDK constructors only write the vtable
/// and zero the fields (no service); a no-op shim would leave the vtable unset for the virtual destructor.
pub const NATIVE_OK: &[&str] =
    &["_ZN2nn7account12AsyncContextC1Ev", "_ZN2nn7account37AsyncNetworkServiceLicenseInfoContextC1Ev"];

/// `nn::os::EventClearMode_ManualClear`: a signalled completion event stays signalled for every wait.
const EVENT_CLEAR_MODE_MANUAL: c_int = 0;

const SYM_CREATE_SYSTEM_EVENT: &str = "_ZN2nn2os17CreateSystemEventEPNS0_15SystemEventTypeENS0_14EventClearModeEb";
const SYM_SIGNAL_SYSTEM_EVENT: &str = "_ZN2nn2os17SignalSystemEventEPNS0_15SystemEventTypeE";

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn is_local_user(uid: *const AccountUid) -> bool {
    // SAFETY: callers pass a guest `Uid const&` or null.
    !uid.is_null() && unsafe { *uid } == cached_uid()
}

/// Writes the local user into `out` (if `max > 0`) and the count into `out_cnt`.
unsafe fn list_local_user(out_cnt: *mut c_int, out: *mut AccountUid, max: c_int) -> u32 {
    if out_cnt.is_null() {
        return RES_ACCOUNT_CANCELLED;
    }
    if !out.is_null() && max > 0 {
        *out = cached_uid();
        *out_cnt = 1;
    } else {
        *out_cnt = 0;
    }
    RES_OK
}

/// Initialises the caller's `nn::os::SystemEvent` (its `SystemEventType` is at the object's address) as a
/// manual-clear event and signals it, through the given `CreateSystemEvent` / `SignalSystemEvent`.
unsafe fn fire_system_event_with(out: *mut c_void, create: Option<usize>, signal: Option<usize>) {
    if out.is_null() {
        return;
    }
    let (Some(create), Some(signal)) = (create, signal) else {
        return;
    };
    let create: unsafe extern "C" fn(*mut c_void, c_int, bool) = core::mem::transmute(create);
    let signal: unsafe extern "C" fn(*mut c_void) = core::mem::transmute(signal);
    create(out, EVENT_CLEAR_MODE_MANUAL, false);
    signal(out);
}

/// A completion event that has already fired (see `fire_system_event_with`), resolved through the active
/// linker as `sys::create_system_event_at` does. Off-target (no active linker) it writes nothing.
unsafe fn fire_system_event_at(out: *mut c_void) {
    if out.is_null() {
        return;
    }
    let guard = kanso_shims_tls_enter();
    let fns = active_linker_with_mut(|l| {
        (l.resolve_symbol(SYM_CREATE_SYSTEM_EVENT).0, l.resolve_symbol(SYM_SIGNAL_SYSTEM_EVENT).0)
    });
    kanso_shims_tls_exit(guard);
    if let Some((create, signal)) = fns {
        fire_system_event_with(out, create, signal);
    }
}

/// Whether Kanso's fs shims answer paths of mount `name` (see `fs::resolve_sd_path`): `rom`, `save`,
/// `cache` and the temporary storage once mounted, `sdmc` always. Any other name is routed to the save
/// directory, so it is mounted exactly when the save data is.
fn is_mounted_in(m: &MountState, name: &[u8]) -> bool {
    let is = |s: &[u8]| name.eq_ignore_ascii_case(s);
    if m.is_rom_name(name) {
        m.rom_mounted
    } else if is(b"save") {
        m.save_mounted
    } else if is(b"cache") {
        m.cache_mounted
    } else if is(b"temp")
        || is(b"tmp")
        || (m.temp_mount_name_len > 0 && is(&m.temp_mount_name[..m.temp_mount_name_len]))
    {
        m.temp_mounted
    } else if is(b"sdmc") {
        true
    } else {
        m.save_mounted
    }
}

// ---------------------------------------------------------------------------
// nn::account: local user
// ---------------------------------------------------------------------------

/// `ListOpenUsers(int*, Uid*, int)`: the local user, open for the whole run (as `PopOpenUsers` reports).
unsafe extern "C" fn shim_account_ListOpenUsers(n: *mut c_int, out: *mut AccountUid, max: c_int) -> u32 {
    list_local_user(n, out, max)
}

/// `ListQualifiedUsers(int*, Uid*, int)`: the local user, qualified for offline play.
unsafe extern "C" fn shim_account_ListQualifiedUsers(n: *mut c_int, out: *mut AccountUid, max: c_int) -> u32 {
    list_local_user(n, out, max)
}

/// `GetUserExistence(bool*, Uid const&)`: true for the local user only.
unsafe extern "C" fn shim_account_GetUserExistence(out: *mut bool, uid: *const AccountUid) -> u32 {
    if out.is_null() {
        return RES_ACCOUNT_CANCELLED;
    }
    *out = is_local_user(uid);
    RES_OK
}

/// `ShowUserSelector(Uid*, UserSelectionSettings const&)`: no UI, picks the local user. Fails (offline) when
/// the settings require a network service account and forbid unqualified users (flags at +0x81 / +0x84),
/// and is cancelled when the settings exclude the local user (eight excluded Uids at +0).
unsafe extern "C" fn shim_account_ShowUserSelector(out: *mut AccountUid, settings: *const u8) -> u32 {
    if out.is_null() {
        return RES_ACCOUNT_CANCELLED;
    }
    let me = cached_uid();
    if !settings.is_null() {
        let nsa_required = *settings.add(0x81) != 0;
        let unqualified_selectable = *settings.add(0x84) != 0;
        if nsa_required && !unqualified_selectable {
            return RES_OFFLINE;
        }
        let excluded = settings as *const AccountUid;
        if (0..8).any(|i| (*excluded.add(i)) == me) {
            return RES_ACCOUNT_CANCELLED;
        }
    }
    *out = me;
    RES_OK
}

/// `ShowUserCreator()`: no UI; the local user already exists, success.
unsafe extern "C" fn shim_account_ShowUserCreator() -> u32 {
    RES_OK
}

/// `PromoteQualification(const Uid&)`: our single offline user is already qualified; succeeds.
unsafe extern "C" fn shim_account_PromoteQualification(_uid: *const c_void) -> u32 {
    RES_OK
}

/// A plain 256x256 baseline JPEG (670 bytes; the profile image of nxkit, MIT): games decode the profile
/// image without checking the Result, so an empty one is not an option.
const PROFILE_JPEG_HEAD: [u8; 285] = [
    0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x01, 0x00,
    0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07, 0x06, 0x05, 0x08, 0x07, 0x07, 0x07, 0x09, 0x09, 0x08,
    0x0a, 0x0c, 0x14, 0x0d, 0x0c, 0x0b, 0x0b, 0x0c, 0x19, 0x12, 0x13, 0x0f, 0x14, 0x1d, 0x1a, 0x1f, 0x1e, 0x1d, 0x1a,
    0x1c, 0x1c, 0x20, 0x24, 0x2e, 0x27, 0x20, 0x22, 0x2c, 0x23, 0x1c, 0x1c, 0x28, 0x37, 0x29, 0x2c, 0x30, 0x31, 0x34,
    0x34, 0x34, 0x1f, 0x27, 0x39, 0x3d, 0x38, 0x32, 0x3c, 0x2e, 0x33, 0x34, 0x32, 0xff, 0xdb, 0x00, 0x43, 0x01, 0x09,
    0x09, 0x09, 0x0c, 0x0b, 0x0c, 0x18, 0x0d, 0x0d, 0x18, 0x32, 0x21, 0x1c, 0x21, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
    0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
    0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0x32,
    0x32, 0x32, 0x32, 0x32, 0x32, 0x32, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x01, 0x00, 0x01, 0x00, 0x03, 0x01, 0x22, 0x00,
    0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xff, 0xc4, 0x00, 0x15, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0xff, 0xc4, 0x00, 0x14, 0x10, 0x01, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff, 0xc4, 0x00, 0x15, 0x01, 0x01,
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0xff, 0xc4,
    0x00, 0x14, 0x11, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x11, 0x03, 0x11, 0x00, 0x3f, 0x00, 0x8e, 0x02, 0xe2, 0x50,
];
/// Zero bytes of entropy-coded data between the head and the end of the image.
const PROFILE_JPEG_ZEROS: usize = 382;
const PROFILE_JPEG_TAIL: [u8; 3] = [0x3f, 0xff, 0xd9];
const PROFILE_JPEG_LEN: usize = PROFILE_JPEG_HEAD.len() + PROFILE_JPEG_ZEROS + PROFILE_JPEG_TAIL.len();

const fn profile_jpeg() -> [u8; PROFILE_JPEG_LEN] {
    let mut v = [0u8; PROFILE_JPEG_LEN];
    let mut i = 0;
    while i < PROFILE_JPEG_HEAD.len() {
        v[i] = PROFILE_JPEG_HEAD[i];
        i += 1;
    }
    let mut j = 0;
    while j < PROFILE_JPEG_TAIL.len() {
        v[PROFILE_JPEG_LEN - PROFILE_JPEG_TAIL.len() + j] = PROFILE_JPEG_TAIL[j];
        j += 1;
    }
    v
}
static PROFILE_JPEG: [u8; PROFILE_JPEG_LEN] = profile_jpeg();

/// `LoadProfileImage(size_t*, void*, size_t, Uid const&)`: the plain JPEG above. The size is the image's,
/// the copy is what the buffer holds (never more than `cap` bytes).
unsafe extern "C" fn shim_account_LoadProfileImage(
    out_size: *mut u64,
    buf: *mut u8,
    cap: u64,
    _uid: *const AccountUid,
) -> u32 {
    if !buf.is_null() {
        let n = usize::try_from(cap).unwrap_or(usize::MAX).min(PROFILE_JPEG_LEN);
        core::ptr::copy_nonoverlapping(PROFILE_JPEG.as_ptr(), buf, n);
    }
    if !out_size.is_null() {
        *out_size = PROFILE_JPEG_LEN as u64;
    }
    RES_OK
}

/// `StoreSaveDataThumbnailImage(Uid const&, void const*, size_t)`: Kanso has no data management screen
/// and keeps no thumbnail; success.
unsafe extern "C" fn shim_account_StoreSaveDataThumbnailImage(
    _uid: *const AccountUid,
    _img: *const c_void,
    _size: u64,
) -> u32 {
    RES_OK
}

/// `DeleteSaveDataThumbnailImage(Uid const&)`: no thumbnail is kept; success.
unsafe extern "C" fn shim_account_DeleteSaveDataThumbnailImage(_uid: *const AccountUid) -> u32 {
    RES_OK
}

// ---------------------------------------------------------------------------
// nn::account: network service account / Nintendo Account (offline: cut)
// ---------------------------------------------------------------------------

/// `GetNetworkServiceAccountId(NetworkServiceAccountId*, UserHandle const&)`: no network account; fails,
/// writes nothing.
unsafe extern "C" fn shim_account_GetNetworkServiceAccountId(_out: *mut u64, _handle: *const AccountUid) -> u32 {
    RES_OFFLINE
}

/// `ShowLicenseRequirementsForNetworkService(UserHandle const&)`: the online membership applet is cut; fails.
unsafe extern "C" fn shim_account_ShowLicenseRequirementsForNetworkService(_handle: *const AccountUid) -> u32 {
    RES_OFFLINE
}

/// `LoadNetworkServiceLicenseInfoAsync(AsyncNetworkServiceLicenseInfoContext*, UserHandle const&)`: no
/// request can start offline; fails, the context is left as its (SDK) constructor made it.
unsafe extern "C" fn shim_account_LoadNetworkServiceLicenseInfoAsync(
    _ctx: *mut c_void,
    _handle: *const AccountUid,
) -> u32 {
    RES_OFFLINE
}

/// `AsyncNetworkServiceLicenseInfoContext::GetNetworkServiceLicenseKind()`: 0, no license (the SDK's own
/// would dereference the never-set IPC object).
unsafe extern "C" fn shim_account_GetNetworkServiceLicenseKind(_this: *mut c_void) -> u32 {
    0
}

/// `CreateNintendoAccountAuthorizationRequest(Context*, UserHandle const&, Parameters const&, void*, size_t)`:
/// Nintendo Account authorization is cut; fails, writes nothing.
unsafe extern "C" fn shim_account_CreateNintendoAccountAuthorizationRequest(
    _ctx: *mut c_void,
    _handle: *const AccountUid,
    _params: *const c_void,
    _buf: *mut c_void,
    _size: u64,
) -> u32 {
    RES_OFFLINE
}

/// `NintendoAccountAuthorizationRequestContext()` / `~NintendoAccountAuthorizationRequestContext()`: the
/// context has no vtable and every member Kanso shims ignores its content; writes nothing.
unsafe extern "C" fn shim_account_NaContext_CtorDtor(_this: *mut c_void) {}

/// `LoadCachedNintendoAccountInfo(...)`: offline; SDK's own dereferences null proxy in shimmed `UserHandle`.
unsafe extern "C" fn shim_account_LoadCachedNintendoAccountInfo(
    _out: *mut c_void,
    _handle: *const AccountUid,
    _buf: *mut c_void,
    _size: usize,
) -> u32 {
    RES_OFFLINE
}

/// `NintendoAccountAuthorizationRequestContext::GetSystemEvent(SystemEvent*)`: the completion event fires
/// immediately.
unsafe extern "C" fn shim_account_NaContext_GetSystemEvent(_this: *mut c_void, ev: *mut c_void) -> u32 {
    fire_system_event_at(ev);
    RES_OK
}

/// `NintendoAccountAuthorizationRequestContext::GetResultWithInteractionIfRequired()`: always fails.
unsafe extern "C" fn shim_account_NaContext_GetResult(_this: *mut c_void) -> u32 {
    RES_OFFLINE
}

/// `NintendoAccountAuthorizationRequestContext::{GetIdToken,GetAuthorizationCode,GetState}(size_t*, char*,
/// size_t)`: no string; the size is 0 and the call fails. The buffer is not touched.
unsafe extern "C" fn shim_account_NaContext_GetString(
    _this: *mut c_void,
    out_size: *mut u64,
    _buf: *mut c_char,
    _cap: u64,
) -> u32 {
    if !out_size.is_null() {
        *out_size = 0;
    }
    RES_OFFLINE
}

// ---------------------------------------------------------------------------
// nn::account::AsyncContext (its constructor stays the SDK's, see the module doc)
// ---------------------------------------------------------------------------

/// `AsyncContext::~AsyncContext()` (D1 / D2): the IPC object at +0x18 is never set by Kanso, so there is no
/// session to close; writes nothing.
unsafe extern "C" fn shim_account_AsyncContext_Dtor(_this: *mut c_void) {}

/// `AsyncContext::operator=(AsyncContext&&)`: the object holds no Kanso state; returns `this` unchanged.
unsafe extern "C" fn shim_account_AsyncContext_MoveAssign(this: *mut c_void, _other: *mut c_void) -> *mut c_void {
    this
}

/// `AsyncContext::GetSystemEvent(SystemEvent*)`: the completion event fires immediately.
unsafe extern "C" fn shim_account_AsyncContext_GetSystemEvent(_this: *mut c_void, ev: *mut c_void) -> u32 {
    fire_system_event_at(ev);
    RES_OK
}

/// `AsyncContext::GetResult()`: networking is cut; always fails.
unsafe extern "C" fn shim_account_AsyncContext_GetResult(_this: *mut c_void) -> u32 {
    RES_OFFLINE
}

/// `AsyncContext::HasDone(bool*)`: always done.
unsafe extern "C" fn shim_account_AsyncContext_HasDone(_this: *mut c_void, done: *mut bool) -> u32 {
    if !done.is_null() {
        *done = true;
    }
    RES_OK
}

/// `AsyncContext::Cancel()`: no request is pending; success.
unsafe extern "C" fn shim_account_AsyncContext_Cancel(_this: *mut c_void) -> u32 {
    RES_OK
}

// ---------------------------------------------------------------------------
// nn::aoc
// ---------------------------------------------------------------------------

/// `ShowAddOnContentLostError(int const*, int)`: the error applet is cut; logged only.
unsafe extern "C" fn shim_aoc_ShowAddOnContentLostError(_indices: *const c_int, n: c_int) {
    log_rust(format_args!("nn::aoc::ShowAddOnContentLostError ({} entries) (cut)", n));
}

// ---------------------------------------------------------------------------
// nn::fs: save data, mounts, file handles (state of fs.rs)
// ---------------------------------------------------------------------------

/// `IsSaveDataExisting(Uid const&)`: true; `fs.rs` creates the save directory at mount time
/// (`EnsureSaveData` succeeds for every user).
unsafe extern "C" fn shim_fs_IsSaveDataExisting(_uid: *const AccountUid) -> bool {
    true
}

/// `IsSaveDataExisting(ApplicationId, Uid const&)`: only this game's save of the local user exists (any
/// other application's would be this game's save under another name, as `MountSaveData` ignores the id).
unsafe extern "C" fn shim_fs_IsSaveDataExisting_app(app: u64, uid: *const AccountUid) -> bool {
    let tid = runtime_cfg_copy().title_id;
    (tid == 0 || app == tid) && is_local_user(uid)
}

/// `ExtendSaveData(Uid const&, long, long)`: the save directory has no size limit; success.
unsafe extern "C" fn shim_fs_ExtendSaveData(_uid: *const AccountUid, _size: i64, _journal: i64) -> u32 {
    RES_OK
}

/// `GetSaveDataSize(long*, long*, Uid const&)`: 256 MiB of data and of journal, like the cache storage. The SDK's
/// own function asks the applet proxy that `nn::oe::Initialize` makes, which Kanso takes over, and faults on its
/// null (Super Smash Bros. Ultimate imports it in eleven places).
unsafe extern "C" fn shim_fs_GetSaveDataSize(size: *mut i64, journal: *mut i64, _uid: *const AccountUid) -> u32 {
    shim_fs_GetCacheStorageSize(size, journal, 0)
}

/// `GetFreeSpaceSize(long*, char const*)`: 256 MiB for any mount (the SD directory has no limit of its own).
unsafe extern "C" fn shim_fs_GetFreeSpaceSize(out: *mut i64, _path: *const c_char) -> u32 {
    if out.is_null() {
        return RES_FS_INVALID_ARG;
    }
    *out = STORAGE_SIZE;
    RES_OK
}

/// `GetCacheStorageSize(long*, long*, int)`: 256 MiB of data and of journal. `fs.rs` keeps no created size
/// and reports every cache storage index as present (`OpenCacheStorageList`, `MountCacheStorage`).
unsafe extern "C" fn shim_fs_GetCacheStorageSize(size: *mut i64, journal: *mut i64, _index: c_int) -> u32 {
    if !size.is_null() {
        *size = STORAGE_SIZE;
    }
    if !journal.is_null() {
        *journal = STORAGE_SIZE;
    }
    RES_OK
}

/// `GetCacheStorageMax(int*, long*)`: the largest cache storage index and the largest data and journal size, from
/// the game's NACP, as the system's application functions answer. The SDK's own function asks
/// `nn::am::GetApplicationFunctions()`, which is null under Kanso: Minecraft for Nintendo Switch read through that
/// null right at the start of `nnMain` (data abort, runs 2026-12-10-minecraft1 to minecraft6).
unsafe extern "C" fn shim_fs_GetCacheStorageMax(index_max: *mut c_int, size_max: *mut i64) -> u32 {
    if !index_max.is_null() {
        *index_max = CACHE_INDEX_MAX.load(Ordering::Relaxed);
    }
    if !size_max.is_null() {
        *size_max = CACHE_SIZE_MAX.load(Ordering::Relaxed);
    }
    RES_OK
}

/// `IsMounted(char const*)`: whether `fs.rs` currently answers paths of that mount (see `is_mounted_in`).
unsafe extern "C" fn shim_fs_IsMounted(name: *const c_char) -> bool {
    if name.is_null() {
        return false;
    }
    let n = cstr_bytes(name, 64);
    let n = n.strip_suffix(b":").unwrap_or(n);
    is_mounted_in(&MOUNTS.lock(), n)
}

/// `IsPathMounted(char const*)`: whether the mount name of `path` (the text before its `:`) is mounted, as
/// `IsMounted` answers. A path without a mount name is not. The SDK's own reads the SDK's mount table, which
/// knows none of Kanso's mounts: its POSIX layer (`open` under `fopen`) then refuses every path. Minecraft for
/// Nintendo Switch reads `rom:/bootstrap.json` with `fopen` and aborts when that fails (run
/// 2026-12-10-minecraft9).
unsafe extern "C" fn shim_fs_IsPathMounted(path: *const c_char) -> bool {
    if path.is_null() {
        return false;
    }
    match crate::shims::fs::split_vfs_path(cstr_bytes(path, 768)) {
        Some((mount, _)) => is_mounted_in(&MOUNTS.lock(), mount),
        None => false,
    }
}

/// The longest path and entry name Kanso's mounts take: 0x300 bytes, as nxkit answers (`NAME_MAX`).
const PATH_LENGTH_MAX: u64 = 0x300;

/// `GetPathLengthMax(unsigned long*, char const*)` and `GetEntryNameLengthMax(unsigned long*, char const*)`:
/// [`PATH_LENGTH_MAX`] for every mount. The SDK's own asks the file system of the mount through the SDK's mount
/// table, as `IsPathMounted` does.
unsafe extern "C" fn shim_fs_GetPathLengthMax(out: *mut u64, _path: *const c_char) -> u32 {
    if out.is_null() {
        return RES_FS_INVALID_ARG;
    }
    *out = PATH_LENGTH_MAX;
    RES_OK
}

/// `GetUtf16PathLengthMax(bool*, unsigned long*, char const*)` and `GetUtf16EntryNameLengthMax(...)`: no UTF-16
/// limit of its own (`false`), and [`PATH_LENGTH_MAX`].
unsafe extern "C" fn shim_fs_GetUtf16PathLengthMax(limited: *mut bool, out: *mut u64, _path: *const c_char) -> u32 {
    if limited.is_null() || out.is_null() {
        return RES_FS_INVALID_ARG;
    }
    *limited = false;
    *out = PATH_LENGTH_MAX;
    RES_OK
}

/// `GetFileOpenMode(FileHandle)`: the mode the game opened a Kanso file handle with, 0 for a handle
/// Kanso did not issue. The SDK's own would dereference Kanso's small integer handle.
unsafe extern "C" fn shim_fs_GetFileOpenMode(handle: u64) -> c_int {
    crate::shims::fs::get_file_slot_copy(handle).map_or(0, |(_, s)| s.mode)
}

// ---------------------------------------------------------------------------
// Registration
// ---------------------------------------------------------------------------

/// Every symbol of this file and its shim.
fn shim_table() -> Vec<(&'static str, usize)> {
    alloc::vec![
        // nn::account: local user
        ("_ZN2nn7account13ListOpenUsersEPiPNS0_3UidEi", shim_account_ListOpenUsers as *const () as usize),
        ("_ZN2nn7account18ListQualifiedUsersEPiPNS0_3UidEi", shim_account_ListQualifiedUsers as *const () as usize),
        ("_ZN2nn7account16GetUserExistenceEPbRKNS0_3UidE", shim_account_GetUserExistence as *const () as usize),
        ("_ZN2nn7account16ShowUserSelectorEPNS0_3UidERKNS0_21UserSelectionSettingsE", shim_account_ShowUserSelector as *const () as usize),
        ("_ZN2nn7account15ShowUserCreatorEv", shim_account_ShowUserCreator as *const () as usize),
        ("_ZN2nn7account20PromoteQualificationERKNS0_3UidE", shim_account_PromoteQualification as *const () as usize),
        ("_ZN2nn7account16LoadProfileImageEPmPvmRKNS0_3UidE", shim_account_LoadProfileImage as *const () as usize),
        ("_ZN2nn7account27StoreSaveDataThumbnailImageERKNS0_3UidEPKvm", shim_account_StoreSaveDataThumbnailImage as *const () as usize),
        ("_ZN2nn7account28DeleteSaveDataThumbnailImageERKNS0_3UidE", shim_account_DeleteSaveDataThumbnailImage as *const () as usize),
        // nn::account: network service account / Nintendo Account
        ("_ZN2nn7account26GetNetworkServiceAccountIdEPNS0_23NetworkServiceAccountIdERKNS0_10UserHandleE", shim_account_GetNetworkServiceAccountId as *const () as usize),
        ("_ZN2nn7account40ShowLicenseRequirementsForNetworkServiceERKNS0_10UserHandleE", shim_account_ShowLicenseRequirementsForNetworkService as *const () as usize),
        ("_ZN2nn7account34LoadNetworkServiceLicenseInfoAsyncEPNS0_37AsyncNetworkServiceLicenseInfoContextERKNS0_10UserHandleE", shim_account_LoadNetworkServiceLicenseInfoAsync as *const () as usize),
        ("_ZN2nn7account37AsyncNetworkServiceLicenseInfoContext28GetNetworkServiceLicenseKindEv", shim_account_GetNetworkServiceLicenseKind as *const () as usize),
        ("_ZN2nn7account41CreateNintendoAccountAuthorizationRequestEPNS0_42NintendoAccountAuthorizationRequestContextERKNS0_10UserHandleERKNS0_45NintendoAccountAuthorizationRequestParametersEPvm", shim_account_CreateNintendoAccountAuthorizationRequest as *const () as usize),
        ("_ZN2nn7account42NintendoAccountAuthorizationRequestContextC1Ev", shim_account_NaContext_CtorDtor as *const () as usize),
        ("_ZN2nn7account25CachedNintendoAccountInfoC1Ev", shim_account_NaContext_CtorDtor as *const () as usize),
        ("_ZN2nn7account29LoadCachedNintendoAccountInfoEPNS0_25CachedNintendoAccountInfoERKNS0_10UserHandleEPvm", shim_account_LoadCachedNintendoAccountInfo as *const () as usize),
        ("_ZN2nn7account42NintendoAccountAuthorizationRequestContextD1Ev", shim_account_NaContext_CtorDtor as *const () as usize),
        ("_ZN2nn7account42NintendoAccountAuthorizationRequestContext14GetSystemEventEPNS_2os11SystemEventE", shim_account_NaContext_GetSystemEvent as *const () as usize),
        ("_ZN2nn7account42NintendoAccountAuthorizationRequestContext34GetResultWithInteractionIfRequiredEv", shim_account_NaContext_GetResult as *const () as usize),
        ("_ZN2nn7account42NintendoAccountAuthorizationRequestContext10GetIdTokenEPmPcm", shim_account_NaContext_GetString as *const () as usize),
        ("_ZN2nn7account42NintendoAccountAuthorizationRequestContext20GetAuthorizationCodeEPmPcm", shim_account_NaContext_GetString as *const () as usize),
        ("_ZN2nn7account42NintendoAccountAuthorizationRequestContext8GetStateEPmPcm", shim_account_NaContext_GetString as *const () as usize),
        // nn::account::AsyncContext
        ("_ZN2nn7account12AsyncContextD1Ev", shim_account_AsyncContext_Dtor as *const () as usize),
        ("_ZN2nn7account12AsyncContextD2Ev", shim_account_AsyncContext_Dtor as *const () as usize),
        ("_ZN2nn7account12AsyncContextaSEOS1_", shim_account_AsyncContext_MoveAssign as *const () as usize),
        ("_ZN2nn7account12AsyncContext14GetSystemEventEPNS_2os11SystemEventE", shim_account_AsyncContext_GetSystemEvent as *const () as usize),
        ("_ZN2nn7account12AsyncContext9GetResultEv", shim_account_AsyncContext_GetResult as *const () as usize),
        ("_ZN2nn7account12AsyncContext7HasDoneEPb", shim_account_AsyncContext_HasDone as *const () as usize),
        ("_ZN2nn7account12AsyncContext6CancelEv", shim_account_AsyncContext_Cancel as *const () as usize),
        // nn::aoc
        ("_ZN2nn3aoc25ShowAddOnContentLostErrorEPKii", shim_aoc_ShowAddOnContentLostError as *const () as usize),
        // nn::fs
        ("_ZN2nn2fs18IsSaveDataExistingERKNS_7account3UidE", shim_fs_IsSaveDataExisting as *const () as usize),
        ("_ZN2nn2fs18IsSaveDataExistingENS_13ApplicationIdERKNS_7account3UidE", shim_fs_IsSaveDataExisting_app as *const () as usize),
        ("_ZN2nn2fs14ExtendSaveDataERKNS_7account3UidEll", shim_fs_ExtendSaveData as *const () as usize),
        ("_ZN2nn2fs16GetFreeSpaceSizeEPlPKc", shim_fs_GetFreeSpaceSize as *const () as usize),
        ("_ZN2nn2fs19GetCacheStorageSizeEPlS1_i", shim_fs_GetCacheStorageSize as *const () as usize),
        ("_ZN2nn2fs18GetCacheStorageMaxEPiPl", shim_fs_GetCacheStorageMax as *const () as usize),
        ("_ZN2nn2fs15GetSaveDataSizeEPlS1_RKNS_7account3UidE", shim_fs_GetSaveDataSize as *const () as usize),
        ("_ZN2nn2fs9IsMountedEPKc", shim_fs_IsMounted as *const () as usize),
        ("_ZN2nn2fs13IsPathMountedEPKc", shim_fs_IsPathMounted as *const () as usize),
        ("_ZN2nn2fs16GetPathLengthMaxEPmPKc", shim_fs_GetPathLengthMax as *const () as usize),
        ("_ZN2nn2fs21GetEntryNameLengthMaxEPmPKc", shim_fs_GetPathLengthMax as *const () as usize),
        ("_ZN2nn2fs21GetUtf16PathLengthMaxEPbPmPKc", shim_fs_GetUtf16PathLengthMax as *const () as usize),
        ("_ZN2nn2fs26GetUtf16EntryNameLengthMaxEPbPmPKc", shim_fs_GetUtf16PathLengthMax as *const () as usize),
        ("_ZN2nn2fs15GetFileOpenModeENS0_10FileHandleE", shim_fs_GetFileOpenMode as *const () as usize),
    ]
}

pub fn register_account(linker: &mut Linker) {
    for (sym, addr) in shim_table() {
        linker.register_shim(sym, addr);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};

    /// The 37 suspect `nn::account` / `nn::aoc` / `nn::fs` imports of `build/shim-audit.md`, minus the two
    /// constructors left to the SDK (module doc).
    const EXPECTED: &[&str] = &[
        "_ZN2nn2fs18IsSaveDataExistingENS_13ApplicationIdERKNS_7account3UidE",
        "_ZN2nn7account12AsyncContext14GetSystemEventEPNS_2os11SystemEventE",
        "_ZN2nn7account12AsyncContext9GetResultEv",
        "_ZN2nn7account12AsyncContextD1Ev",
        "_ZN2nn2fs16GetFreeSpaceSizeEPlPKc",
        "_ZN2nn2fs18IsSaveDataExistingERKNS_7account3UidE",
        "_ZN2nn7account16ShowUserSelectorEPNS0_3UidERKNS0_21UserSelectionSettingsE",
        "_ZN2nn7account26GetNetworkServiceAccountIdEPNS0_23NetworkServiceAccountIdERKNS0_10UserHandleE",
        "_ZN2nn2fs14ExtendSaveDataERKNS_7account3UidEll",
        "_ZN2nn2fs15GetFileOpenModeENS0_10FileHandleE",
        "_ZN2nn2fs19GetCacheStorageSizeEPlS1_i",
        "_ZN2nn2fs18GetCacheStorageMaxEPiPl",
        "_ZN2nn2fs9IsMountedEPKc",
        "_ZN2nn2fs13IsPathMountedEPKc",
        "_ZN2nn2fs16GetPathLengthMaxEPmPKc",
        "_ZN2nn2fs21GetEntryNameLengthMaxEPmPKc",
        "_ZN2nn2fs21GetUtf16PathLengthMaxEPbPmPKc",
        "_ZN2nn2fs26GetUtf16EntryNameLengthMaxEPbPmPKc",
        "_ZN2nn3aoc25ShowAddOnContentLostErrorEPKii",
        "_ZN2nn7account12AsyncContext6CancelEv",
        "_ZN2nn7account12AsyncContext7HasDoneEPb",
        "_ZN2nn7account12AsyncContextaSEOS1_",
        "_ZN2nn7account13ListOpenUsersEPiPNS0_3UidEi",
        "_ZN2nn7account15ShowUserCreatorEv",
        "_ZN2nn7account20PromoteQualificationERKNS0_3UidE",
        "_ZN2nn7account16GetUserExistenceEPbRKNS0_3UidE",
        "_ZN2nn7account16LoadProfileImageEPmPvmRKNS0_3UidE",
        "_ZN2nn7account18ListQualifiedUsersEPiPNS0_3UidEi",
        "_ZN2nn7account27StoreSaveDataThumbnailImageERKNS0_3UidEPKvm",
        "_ZN2nn7account28DeleteSaveDataThumbnailImageERKNS0_3UidE",
        "_ZN2nn7account40ShowLicenseRequirementsForNetworkServiceERKNS0_10UserHandleE",
        "_ZN2nn7account41CreateNintendoAccountAuthorizationRequestEPNS0_42NintendoAccountAuthorizationRequestContextERKNS0_10UserHandleERKNS0_45NintendoAccountAuthorizationRequestParametersEPvm",
        "_ZN2nn7account42NintendoAccountAuthorizationRequestContext10GetIdTokenEPmPcm",
        "_ZN2nn7account42NintendoAccountAuthorizationRequestContext14GetSystemEventEPNS_2os11SystemEventE",
        "_ZN2nn7account42NintendoAccountAuthorizationRequestContext20GetAuthorizationCodeEPmPcm",
        "_ZN2nn7account42NintendoAccountAuthorizationRequestContext34GetResultWithInteractionIfRequiredEv",
        "_ZN2nn7account42NintendoAccountAuthorizationRequestContext8GetStateEPmPcm",
        "_ZN2nn7account42NintendoAccountAuthorizationRequestContextC1Ev",
        "_ZN2nn7account42NintendoAccountAuthorizationRequestContextD1Ev",
        "_ZN2nn7account12AsyncContextD2Ev",
        "_ZN2nn7account34LoadNetworkServiceLicenseInfoAsyncEPNS0_37AsyncNetworkServiceLicenseInfoContextERKNS0_10UserHandleE",
        "_ZN2nn7account37AsyncNetworkServiceLicenseInfoContext28GetNetworkServiceLicenseKindEv",
        "_ZN2nn7account25CachedNintendoAccountInfoC1Ev",
        "_ZN2nn7account29LoadCachedNintendoAccountInfoEPNS0_25CachedNintendoAccountInfoERKNS0_10UserHandleEPvm",
        "_ZN2nn2fs15GetSaveDataSizeEPlS1_RKNS_7account3UidE",
    ];

    #[test]
    fn every_symbol_resolves_as_a_shim_and_none_is_registered_twice() {
        let mut linker = Linker::new();
        register_account(&mut linker);
        for sym in EXPECTED {
            assert!(linker.resolve_symbol(sym).1, "missing shim {sym}");
        }
        assert_eq!(shim_table().len(), EXPECTED.len());
        for native in ["_ZN2nn7account12AsyncContextC1Ev", "_ZN2nn7account37AsyncNetworkServiceLicenseInfoContextC1Ev"]
        {
            assert!(!linker.resolve_symbol(native).1, "{native} must stay the SDK's");
        }

        // No other shim file registers these names (the first registration would be overridden silently).
        let mut others = Linker::new();
        crate::shims::sys::register_sys(&mut others, false);
        crate::shims::fs::register_fs(&mut others);
        for sym in EXPECTED {
            assert!(!others.resolve_symbol(sym).1, "{sym} is already shimmed elsewhere");
        }
    }

    #[test]
    fn local_user_queries() {
        unsafe {
            let me = cached_uid();
            let mut cnt = -1;
            let mut out = [AccountUid { uid: [7, 7] }; 2];
            assert_eq!(shim_account_ListOpenUsers(&mut cnt, out.as_mut_ptr(), 2), RES_OK);
            assert_eq!((cnt, out[0], out[1]), (1, me, AccountUid { uid: [7, 7] }));
            assert_eq!(shim_account_ListQualifiedUsers(&mut cnt, out.as_mut_ptr(), 0), RES_OK);
            assert_eq!(cnt, 0);
            assert_ne!(shim_account_ListQualifiedUsers(core::ptr::null_mut(), out.as_mut_ptr(), 2), RES_OK);

            let mut exists = false;
            assert_eq!(shim_account_GetUserExistence(&mut exists, &me), RES_OK);
            assert!(exists);
            let other = AccountUid { uid: [me.uid[0] ^ 1, me.uid[1]] };
            assert_eq!(shim_account_GetUserExistence(&mut exists, &other), RES_OK);
            assert!(!exists);

            assert_eq!(shim_account_ShowUserCreator(), RES_OK);
            assert_eq!(shim_account_PromoteQualification(core::ptr::null()), RES_OK);
            assert_eq!(shim_account_StoreSaveDataThumbnailImage(&me, [0u8; 4].as_ptr().cast(), 4), RES_OK);
            assert_eq!(shim_account_DeleteSaveDataThumbnailImage(&me), RES_OK);
        }
    }

    #[test]
    fn user_selector_picks_the_local_user_unless_excluded_or_online_only() {
        unsafe {
            let me = cached_uid();
            // UserSelectionSettings: 8 excluded Uids, then five flags (0x88 bytes with padding).
            let mut settings = [0u64; 0x88 / 8];
            let s = settings.as_mut_ptr() as *mut u8;
            let mut out = AccountUid { uid: [9, 9] };
            assert_eq!(shim_account_ShowUserSelector(&mut out, core::ptr::null()), RES_OK);
            assert_eq!(out, me);

            // Other users excluded: the local user is still picked.
            let other = AccountUid { uid: [me.uid[0] ^ 1, me.uid[1]] };
            for i in 0..8 {
                *(s as *mut AccountUid).add(i) = other;
            }
            out = AccountUid { uid: [9, 9] };
            assert_eq!(shim_account_ShowUserSelector(&mut out, s), RES_OK);
            assert_eq!(out, me);

            *(s as *mut AccountUid).add(5) = me;
            out = AccountUid { uid: [9, 9] };
            assert_eq!(shim_account_ShowUserSelector(&mut out, s), RES_ACCOUNT_CANCELLED);
            assert_eq!(out, AccountUid { uid: [9, 9] });
            *(s as *mut AccountUid).add(5) = other;

            *s.add(0x81) = 1; // network service account required
            assert_eq!(shim_account_ShowUserSelector(&mut out, s), RES_OFFLINE);
            *s.add(0x84) = 1; // unqualified users selectable
            assert_eq!(shim_account_ShowUserSelector(&mut out, s), RES_OK);
            assert_eq!(out, me);
        }
    }

    #[test]
    fn profile_image_is_a_jpeg_and_never_overflows_the_buffer() {
        unsafe {
            let me = cached_uid();
            let mut size = 0u64;
            let mut buf = [0xAAu8; 16 + 8];
            assert_eq!(shim_account_LoadProfileImage(&mut size, buf.as_mut_ptr(), 16, &me), RES_OK);
            assert_eq!(size, 670);
            assert_eq!(&buf[..4], &[0xff, 0xd8, 0xff, 0xe0]);
            assert!(buf[16..].iter().all(|&b| b == 0xAA));

            let mut full = [0u8; 1024];
            assert_eq!(shim_account_LoadProfileImage(&mut size, full.as_mut_ptr(), 1024, &me), RES_OK);
            assert_eq!(&full[667..670], &[0x3f, 0xff, 0xd9]);
            assert!(full[670..].iter().all(|&b| b == 0));

            assert_eq!(shim_account_LoadProfileImage(&mut size, core::ptr::null_mut(), 0, &me), RES_OK);
            assert_eq!(size, 670);
        }
    }

    #[test]
    fn online_accounts_fail_and_async_contexts_are_done() {
        unsafe {
            let h = cached_uid();
            let mut ctx = [0x55u8; 64];
            let c = ctx.as_mut_ptr() as *mut c_void;
            let mut nsa = 0x1234u64;
            assert_eq!(shim_account_GetNetworkServiceAccountId(&mut nsa, &h), RES_OFFLINE);
            assert_eq!(nsa, 0x1234);
            assert_eq!(shim_account_ShowLicenseRequirementsForNetworkService(&h), RES_OFFLINE);
            assert_eq!(shim_account_LoadNetworkServiceLicenseInfoAsync(c, &h), RES_OFFLINE);
            assert_eq!(shim_account_GetNetworkServiceLicenseKind(c), 0);
            assert_eq!(
                shim_account_CreateNintendoAccountAuthorizationRequest(
                    c,
                    &h,
                    core::ptr::null(),
                    core::ptr::null_mut(),
                    0
                ),
                RES_OFFLINE
            );
            shim_account_NaContext_CtorDtor(c);
            assert_eq!(shim_account_NaContext_GetResult(c), RES_OFFLINE);
            let mut n = 99u64;
            let mut s = [0x11 as c_char; 8];
            assert_eq!(shim_account_NaContext_GetString(c, &mut n, s.as_mut_ptr(), 8), RES_OFFLINE);
            assert_eq!(n, 0);
            assert!(s.iter().all(|&b| b == 0x11));

            let mut done = false;
            assert_eq!(shim_account_AsyncContext_HasDone(c, &mut done), RES_OK);
            assert!(done);
            assert_eq!(shim_account_AsyncContext_Cancel(c), RES_OK);
            assert_eq!(shim_account_AsyncContext_GetResult(c), RES_OFFLINE);
            let mut other = [0u8; 64];
            assert_eq!(shim_account_AsyncContext_MoveAssign(c, other.as_mut_ptr().cast()), c);
            shim_account_AsyncContext_Dtor(c);
            // None of the context members wrote into the game-owned object.
            assert!(ctx.iter().all(|&b| b == 0x55));

            // Off-target there is no active linker: GetSystemEvent writes nothing and succeeds.
            let mut ev = [0x77u8; 48];
            assert_eq!(shim_account_AsyncContext_GetSystemEvent(c, ev.as_mut_ptr().cast()), RES_OK);
            assert_eq!(shim_account_NaContext_GetSystemEvent(c, ev.as_mut_ptr().cast()), RES_OK);
            assert!(ev.iter().all(|&b| b == 0x77));
        }
    }

    static CREATED: AtomicUsize = AtomicUsize::new(0);
    static SIGNALLED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "C" fn fake_create(ev: *mut c_void, mode: c_int, inter: bool) {
        assert_eq!((mode, inter), (EVENT_CLEAR_MODE_MANUAL, false));
        CREATED.store(ev as usize, Ordering::SeqCst);
    }
    unsafe extern "C" fn fake_signal(ev: *mut c_void) {
        assert_eq!(CREATED.load(Ordering::SeqCst), ev as usize, "signalled before created");
        SIGNALLED.store(ev as usize, Ordering::SeqCst);
    }

    #[test]
    fn completion_event_is_created_then_signalled() {
        unsafe {
            let mut ev = [0u8; 48];
            let p = ev.as_mut_ptr() as *mut c_void;
            fire_system_event_with(p, Some(fake_create as *const () as usize), None);
            assert_eq!(CREATED.load(Ordering::SeqCst), 0);
            fire_system_event_with(p, Some(fake_create as *const () as usize), Some(fake_signal as *const () as usize));
            assert_eq!(CREATED.load(Ordering::SeqCst), p as usize);
            assert_eq!(SIGNALLED.load(Ordering::SeqCst), p as usize);
        }
    }

    #[test]
    fn save_data_and_storage_sizes() {
        unsafe {
            let me = cached_uid();
            assert!(shim_fs_IsSaveDataExisting(&me));
            let tid = runtime_cfg_copy().title_id;
            assert!(shim_fs_IsSaveDataExisting_app(tid, &me));
            let other = AccountUid { uid: [me.uid[0] ^ 1, me.uid[1]] };
            assert!(!shim_fs_IsSaveDataExisting_app(tid, &other));
            assert!(!shim_fs_IsSaveDataExisting_app(tid, core::ptr::null()));
            if tid != 0 {
                assert!(!shim_fs_IsSaveDataExisting_app(tid ^ 0x1000, &me));
            }
            assert_eq!(shim_fs_ExtendSaveData(&me, 64 << 20, 16 << 20), RES_OK);

            let mut free = 0i64;
            assert_eq!(shim_fs_GetFreeSpaceSize(&mut free, c"save:/".as_ptr()), RES_OK);
            assert_eq!(free, STORAGE_SIZE);
            assert_eq!(shim_fs_GetFreeSpaceSize(core::ptr::null_mut(), c"save:/".as_ptr()), RES_FS_INVALID_ARG);

            let (mut size, mut journal) = (0i64, 0i64);
            assert_eq!(shim_fs_GetCacheStorageSize(&mut size, &mut journal, 0), RES_OK);
            assert_eq!((size, journal), (STORAGE_SIZE, STORAGE_SIZE));
            assert_eq!(shim_fs_GetCacheStorageSize(&mut size, core::ptr::null_mut(), 1), RES_OK);
        }
    }

    #[test]
    fn the_save_data_size_does_not_go_through_the_applet_proxy() {
        let mut l = Linker::new();
        register_account(&mut l);
        assert!(l.resolve_symbol("_ZN2nn2fs15GetSaveDataSizeEPlS1_RKNS_7account3UidE").1);
        let (mut size, mut journal) = (0i64, 0i64);
        assert_eq!(unsafe { shim_fs_GetSaveDataSize(&mut size, &mut journal, core::ptr::null()) }, RES_OK);
        assert_eq!((size, journal), (STORAGE_SIZE, STORAGE_SIZE));
    }

    /// Minecraft for Nintendo Switch faulted in the SDK's `GetCacheStorageMax` (it reads through the null
    /// application functions of `nn::am`). The shim answers from the NACP: index 1 and 0x10800000 bytes there.
    #[test]
    fn the_cache_storage_max_comes_from_the_nacp() {
        let mut l = Linker::new();
        register_account(&mut l);
        assert!(l.resolve_symbol("_ZN2nn2fs18GetCacheStorageMaxEPiPl").1);
        let mut nacp = vec![0u8; 0x4000];
        nacp[NACP_CACHE_SIZE_MAX..NACP_CACHE_SIZE_MAX + 8].copy_from_slice(&0x1080_0000i64.to_le_bytes());
        nacp[NACP_CACHE_INDEX_MAX..NACP_CACHE_INDEX_MAX + 2].copy_from_slice(&1u16.to_le_bytes());
        set_cache_storage_max(&nacp);
        let (mut index, mut size) = (-1, -1i64);
        assert_eq!(unsafe { shim_fs_GetCacheStorageMax(&mut index, &mut size) }, RES_OK);
        assert_eq!((index, size), (1, 0x1080_0000));
        assert_eq!(unsafe { shim_fs_GetCacheStorageMax(core::ptr::null_mut(), core::ptr::null_mut()) }, RES_OK);
        set_cache_storage_max(&nacp[..0x100]);
        assert_eq!(unsafe { shim_fs_GetCacheStorageMax(&mut index, &mut size) }, RES_OK);
        assert_eq!((index, size), (0, 0));
    }

    #[test]
    fn mount_table_answers_is_mounted() {
        let mut temp_mount_name = [0u8; 64];
        temp_mount_name[..7].copy_from_slice(b"scratch");
        let mut m = MountState {
            rom_mounted: false,
            save_mounted: false,
            cache_mounted: false,
            cache_dir: [0; 512],
            cache_dir_len: 0,
            cache_list_open: false,
            cache_list_done: false,
            temp_mounted: false,
            temp_dir: [0; 512],
            temp_dir_len: 0,
            temp_mount_name,
            temp_mount_name_len: 7,
            rom_names: [[0; crate::shims::fs::ROM_NAME_CAP]; crate::shims::fs::ROM_NAME_SLOTS],
            rom_name_lens: [0; crate::shims::fs::ROM_NAME_SLOTS],
        };
        for n in [&b"rom"[..], b"save", b"cache", b"scratch", b"data"] {
            assert!(!is_mounted_in(&m, n), "{n:?}");
        }
        assert!(is_mounted_in(&m, b"sdmc"));
        m.rom_mounted = true;
        m.save_mounted = true;
        m.cache_mounted = true;
        m.temp_mounted = true;
        for n in [&b"ROM"[..], b"romfs", b"save", b"cache", b"scratch", b"temp", b"data"] {
            assert!(is_mounted_in(&m, n), "{n:?}");
        }
        // A name the game mounted the RomFS under is mounted like `rom`.
        assert!(m.add_rom_name(b"Content"));
        m.save_mounted = false;
        assert!(is_mounted_in(&m, b"Content"));
        assert!(!is_mounted_in(&m, b"data"), "an unknown name follows the save data");
        assert!(!unsafe { shim_fs_IsMounted(core::ptr::null()) });
    }

    /// The SDK's POSIX layer asks these before it opens a path (Minecraft for Nintendo Switch: `fopen` of
    /// `rom:/bootstrap.json`). They must answer from Kanso's mounts, not from the SDK's empty mount table.
    #[test]
    fn the_posix_layer_queries_answer_from_kanso_mounts() {
        let mut l = Linker::new();
        register_account(&mut l);
        for sym in [
            "_ZN2nn2fs13IsPathMountedEPKc",
            "_ZN2nn2fs16GetPathLengthMaxEPmPKc",
            "_ZN2nn2fs21GetEntryNameLengthMaxEPmPKc",
            "_ZN2nn2fs21GetUtf16PathLengthMaxEPbPmPKc",
            "_ZN2nn2fs26GetUtf16EntryNameLengthMaxEPbPmPKc",
        ] {
            assert!(l.resolve_symbol(sym).1, "{sym}");
        }
        unsafe {
            assert!(shim_fs_IsPathMounted(c"sdmc:/kanso/x".as_ptr()));
            assert!(!shim_fs_IsPathMounted(c"bootstrap.json".as_ptr()));
            assert!(!shim_fs_IsPathMounted(core::ptr::null()));
            let mut n = 0u64;
            assert_eq!(shim_fs_GetPathLengthMax(&mut n, c"rom:/a".as_ptr()), RES_OK);
            assert_eq!(n, PATH_LENGTH_MAX);
            assert_eq!(shim_fs_GetPathLengthMax(core::ptr::null_mut(), c"rom:/a".as_ptr()), RES_FS_INVALID_ARG);
            let mut limited = true;
            assert_eq!(shim_fs_GetUtf16PathLengthMax(&mut limited, &mut n, c"rom:/a".as_ptr()), RES_OK);
            assert!(!limited);
        }
    }

    #[test]
    fn file_open_mode_follows_kanso_file_handles() {
        unsafe {
            assert_eq!(shim_fs_GetFileOpenMode(0), 0);
            // A handle fs.rs never issued.
            assert_eq!(shim_fs_GetFileOpenMode(0x7fff_0000), 0);
        }
    }

    #[test]
    fn aoc_lost_error_is_only_logged() {
        unsafe { shim_aoc_ShowAddOnContentLostError([1, 2].as_ptr(), 2) };
    }

    #[test]
    fn cached_nintendo_account_info_is_shimmed_offline() {
        let mut l = Linker::new();
        register_account(&mut l);
        for sym in [
            "_ZN2nn7account25CachedNintendoAccountInfoC1Ev",
            "_ZN2nn7account29LoadCachedNintendoAccountInfoEPNS0_25CachedNintendoAccountInfoERKNS0_10UserHandleEPvm",
        ] {
            assert!(l.resolve_symbol(sym).1, "missing shim {sym}");
        }
        let uid = AccountUid { uid: [1, 2] };
        assert_eq!(
            unsafe {
                shim_account_LoadCachedNintendoAccountInfo(
                    core::ptr::null_mut(),
                    &uid,
                    core::ptr::null_mut(),
                    0,
                )
            },
            RES_OFFLINE
        );
    }
}
