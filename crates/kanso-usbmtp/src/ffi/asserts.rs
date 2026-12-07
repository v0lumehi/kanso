use super::*;

// --- Compile-time ABI assertions (aarch64-none-elf) ---

const _: () = assert!(core::mem::size_of::<Thread>() == 56);
const _: () = assert!(core::mem::align_of::<Thread>() == 8);
const _: () = assert!(core::mem::size_of::<Event>() == 12);
const _: () = assert!(core::mem::align_of::<Event>() == 4);
const _: () = assert!(core::mem::size_of::<Service>() == 16);
const _: () = assert!(core::mem::align_of::<Service>() == 4);

const _: () = assert!(core::mem::size_of::<SetSysSerialNumber>() == 24);
const _: () = assert!(core::mem::align_of::<SetSysSerialNumber>() == 1);

const _: () = assert!(core::mem::size_of::<UsbDsInterface>() == 56);
const _: () = assert!(core::mem::align_of::<UsbDsInterface>() == 4);
const _: () = assert!(core::mem::size_of::<UsbDsEndpoint>() == 32);
const _: () = assert!(core::mem::align_of::<UsbDsEndpoint>() == 4);
const _: () = assert!(core::mem::size_of::<UsbDsReportEntry>() == 16);
const _: () = assert!(core::mem::size_of::<UsbDsReportData>() == 132);

const _: () = assert!(core::mem::size_of::<UsbDeviceDescriptor>() == 18);
const _: () = assert!(core::mem::align_of::<UsbDeviceDescriptor>() == 2);
const _: () = assert!(core::mem::size_of::<UsbInterfaceDescriptor>() == 9);
const _: () = assert!(core::mem::align_of::<UsbInterfaceDescriptor>() == 1);
const _: () = assert!(core::mem::size_of::<UsbEndpointDescriptor>() == 7);
const _: () = assert!(core::mem::align_of::<UsbEndpointDescriptor>() == 1);
const _: () = assert!(core::mem::size_of::<UsbSsEndpointCompanionDescriptor>() == 6);
const _: () = assert!(core::mem::align_of::<UsbSsEndpointCompanionDescriptor>() == 2);

const _: () = assert!(core::mem::size_of::<CStat>() == 104);
const _: () = assert!(core::mem::align_of::<CStat>() == 8);
const _: () = assert!(core::mem::offset_of!(CStat, st_mode) == 4);
const _: () = assert!(core::mem::offset_of!(CStat, st_size) == 16);
const _: () = assert!(core::mem::offset_of!(CStat, st_mtim) == 40);
const _: () = assert!(core::mem::size_of::<CStatVfs>() == 80);
const _: () = assert!(core::mem::align_of::<CStatVfs>() == 8);
const _: () = assert!(core::mem::size_of::<CDirent>() == 260);
const _: () = assert!(core::mem::align_of::<CDirent>() == 2);
const _: () = assert!(core::mem::offset_of!(CDirent, d_type) == 2);
const _: () = assert!(core::mem::offset_of!(CDirent, d_name) == 3);
const _: () = assert!(core::mem::size_of::<CTm>() == 36);
const _: () = assert!(core::mem::align_of::<CTm>() == 4);

