use super::*;

// --- Compile-time ABI assertions (aarch64-none-elf) ---

const _: () = assert!(core::mem::size_of::<HidAnalogStickState>() == 8);
const _: () = assert!(core::mem::align_of::<HidAnalogStickState>() == 4);
const _: () = assert!(core::mem::size_of::<PadState>() == 56);
const _: () = assert!(core::mem::align_of::<PadState>() == 8);
const _: () = assert!(core::mem::offset_of!(PadState, buttons_cur) == 16);
const _: () = assert!(core::mem::offset_of!(PadState, buttons_old) == 24);
const _: () = assert!(core::mem::offset_of!(PadState, sticks) == 32);

const _: () = assert!(core::mem::size_of::<HidTouchState>() == 40);
const _: () = assert!(core::mem::align_of::<HidTouchState>() == 8);
const _: () = assert!(core::mem::offset_of!(HidTouchState, x) == 16);
const _: () = assert!(core::mem::offset_of!(HidTouchState, y) == 20);
const _: () = assert!(core::mem::size_of::<HidTouchScreenState>() == 656);
const _: () = assert!(core::mem::align_of::<HidTouchScreenState>() == 8);
const _: () = assert!(core::mem::offset_of!(HidTouchScreenState, count) == 8);
const _: () = assert!(core::mem::offset_of!(HidTouchScreenState, touches) == 16);

const _: () = assert!(core::mem::size_of::<Mutex>() == 4);
const _: () = assert!(core::mem::size_of::<CondVar>() == 4);
const _: () = assert!(core::mem::size_of::<Thread>() == 56);
const _: () = assert!(core::mem::align_of::<Thread>() == 8);
const _: () = assert!(core::mem::size_of::<Service>() == 16);
const _: () = assert!(core::mem::align_of::<Service>() == 4);

const _: () = assert!(core::mem::size_of::<NsApplicationRecord>() == 24);
const _: () = assert!(core::mem::align_of::<NsApplicationRecord>() == 8);
const _: () = assert!(core::mem::size_of::<NsApplicationContentMetaStatus>() == 16);
const _: () = assert!(core::mem::align_of::<NsApplicationContentMetaStatus>() == 8);
const _: () = assert!(core::mem::size_of::<FsCodeInfo>() == 420);
const _: () = assert!(core::mem::align_of::<FsCodeInfo>() == 1);

const _: () = assert!(core::mem::size_of::<ZstdInBuffer>() == 24);
const _: () = assert!(core::mem::align_of::<ZstdInBuffer>() == 8);
const _: () = assert!(core::mem::size_of::<ZstdOutBuffer>() == 24);
const _: () = assert!(core::mem::align_of::<ZstdOutBuffer>() == 8);

const _: () = assert!(core::mem::size_of::<CStat>() == 104);
const _: () = assert!(core::mem::align_of::<CStat>() == 8);
const _: () = assert!(core::mem::offset_of!(CStat, st_mode) == 4);
const _: () = assert!(core::mem::offset_of!(CStat, st_size) == 16);
const _: () = assert!(core::mem::offset_of!(CStat, st_mtim) == 40);
const _: () = assert!(core::mem::size_of::<CStatVfs>() == 80);
const _: () = assert!(core::mem::align_of::<CStatVfs>() == 8);
const _: () = assert!(core::mem::offset_of!(CStatVfs, f_blocks) == 16);
const _: () = assert!(core::mem::offset_of!(CStatVfs, f_bavail) == 32);
const _: () = assert!(core::mem::size_of::<CDirent>() == 260);
const _: () = assert!(core::mem::align_of::<CDirent>() == 2);
const _: () = assert!(core::mem::offset_of!(CDirent, d_type) == 2);
const _: () = assert!(core::mem::offset_of!(CDirent, d_name) == 3);
const _: () = assert!(core::mem::size_of::<CTm>() == 36);
const _: () = assert!(core::mem::align_of::<CTm>() == 4);
