//! Pure-Rust Switch 2 `usb:ds` MTP bulk transport preserving `usb_transport.c`'s
//! `k_switch2_plan` (`cmd 6`, `BUF_MAP`, `full=true`, `super=true`) and 5-phase `probe()`.

use alloc::format;
use alloc::string::String;

use crate::ffi::{
    r_description, r_module, r_succeeded, ResultCode, UsbDeviceDescriptor, UsbDeviceSpeed,
    UsbEndpointDescriptor, UsbInterfaceDescriptor, UsbSsEndpointCompanionDescriptor,
    USB_DEVICE_SPEED_SUPER, USB_DT_BOS, USB_DT_DEVICE, USB_DT_DEVICE_CAPABILITY,
    USB_DT_DEVICE_SIZE, USB_DT_ENDPOINT, USB_DT_ENDPOINT_SIZE, USB_DT_INTERFACE,
    USB_DT_INTERFACE_SIZE, USB_DT_SS_ENDPOINT_COMPANION, USB_DT_SS_ENDPOINT_COMPANION_SIZE,
    USB_ENDPOINT_IN, USB_ENDPOINT_OUT, USB_TRANSFER_TYPE_BULK, USB_TRANSFER_TYPE_INTERRUPT,
};

pub const MTP_VID: u16 = 0x057e;
pub const MTP_PID: u16 = 0x201d;
pub const WAIT_SLICE_NS: u64 = 100_000_000;
pub const MAX_INTERFACE_SLOTS: u8 = 4;
pub const RC_SESSION_CLOSED: u32 = 0xF601;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum BufKind {
    Map,
    Auto,
    Ptr,
}

impl BufKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Map => "map",
            Self::Auto => "auto",
            Self::Ptr => "ptr",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct UsbPlan {
    pub cmd: u32,
    pub buf: BufKind,
    pub pre11: bool,
    pub blob: bool,
    pub full: bool,
    pub super_: bool,
}

pub const K_LIBNX_PLAN: UsbPlan = UsbPlan {
    cmd: 10,
    buf: BufKind::Map,
    pre11: false,
    blob: false,
    full: true,
    super_: true,
};

pub const K_SWITCH2_PLAN: UsbPlan = UsbPlan {
    cmd: 6,
    buf: BufKind::Map,
    pre11: false,
    blob: false,
    full: true,
    super_: true,
};

#[repr(C)]
#[derive(Copy, Clone)]
pub struct MtpDescs {
    pub intf: UsbInterfaceDescriptor,
    pub in_ep: UsbEndpointDescriptor,
    pub out_ep: UsbEndpointDescriptor,
    pub irq_ep: UsbEndpointDescriptor,
}

const _: () = assert!(core::mem::size_of::<MtpDescs>() == 30);

pub const K_COMP_BULK: UsbSsEndpointCompanionDescriptor = UsbSsEndpointCompanionDescriptor {
    b_length: USB_DT_SS_ENDPOINT_COMPANION_SIZE,
    b_descriptor_type: USB_DT_SS_ENDPOINT_COMPANION,
    b_max_burst: 0x0F,
    bm_attributes: 0,
    w_bytes_per_interval: 0,
};

pub const K_COMP_IRQ: UsbSsEndpointCompanionDescriptor = UsbSsEndpointCompanionDescriptor {
    b_length: USB_DT_SS_ENDPOINT_COMPANION_SIZE,
    b_descriptor_type: USB_DT_SS_ENDPOINT_COMPANION,
    b_max_burst: 0,
    bm_attributes: 0,
    w_bytes_per_interval: 0x18,
};

pub const K_BOS: [u8; 0x16] = [
    0x05,
    USB_DT_BOS,
    0x16,
    0x00,
    0x02,
    0x07,
    USB_DT_DEVICE_CAPABILITY,
    0x02,
    0x02,
    0x00,
    0x00,
    0x00,
    0x0A,
    USB_DT_DEVICE_CAPABILITY,
    0x03,
    0x00,
    0x0E,
    0x00,
    0x03,
    0x00,
    0x00,
    0x00,
];

pub fn rc_short(rc: ResultCode) -> String {
    if r_succeeded(rc) {
        String::from("ok")
    } else if rc == RC_SESSION_CLOSED {
        String::from("closed")
    } else if r_module(rc) == 293 {
        format!("u{}", r_description(rc))
    } else {
        format!("{:04}-{:04}", 2000 + r_module(rc), r_description(rc))
    }
}

pub const fn rc_char(rc: ResultCode) -> char {
    if r_succeeded(rc) {
        'o'
    } else if rc == RC_SESSION_CLOSED {
        'x'
    } else if r_module(rc) == 293 {
        'u'
    } else if r_module(rc) == 10 || r_module(rc) == 11 {
        's'
    } else if r_module(rc) == 1 {
        'k'
    } else {
        '?'
    }
}

pub fn fill_descs(slot: u8, i_interface: u8) -> MtpDescs {
    MtpDescs {
        intf: UsbInterfaceDescriptor {
            b_length: USB_DT_INTERFACE_SIZE,
            b_descriptor_type: USB_DT_INTERFACE,
            b_interface_number: slot,
            b_alternate_setting: 0,
            b_num_endpoints: 3,
            b_interface_class: 0x06,
            b_interface_sub_class: 0x01,
            b_interface_protocol: 0x01,
            i_interface,
        },
        in_ep: UsbEndpointDescriptor {
            b_length: USB_DT_ENDPOINT_SIZE,
            b_descriptor_type: USB_DT_ENDPOINT,
            b_endpoint_address: USB_ENDPOINT_IN + slot + 1,
            bm_attributes: USB_TRANSFER_TYPE_BULK,
            w_max_packet_size: 0,
            b_interval: 0,
        },
        out_ep: UsbEndpointDescriptor {
            b_length: USB_DT_ENDPOINT_SIZE,
            b_descriptor_type: USB_DT_ENDPOINT,
            b_endpoint_address: USB_ENDPOINT_OUT + slot + 1,
            bm_attributes: USB_TRANSFER_TYPE_BULK,
            w_max_packet_size: 0,
            b_interval: 0,
        },
        irq_ep: UsbEndpointDescriptor {
            b_length: USB_DT_ENDPOINT_SIZE,
            b_descriptor_type: USB_DT_ENDPOINT,
            b_endpoint_address: USB_ENDPOINT_IN + slot + 2,
            bm_attributes: USB_TRANSFER_TYPE_INTERRUPT,
            w_max_packet_size: 0x18,
            b_interval: 0x06,
        },
    }
}

pub fn fill_device_descriptor(
    i_manufacturer: u8,
    i_product: u8,
    i_serial: u8,
) -> UsbDeviceDescriptor {
    UsbDeviceDescriptor {
        b_length: USB_DT_DEVICE_SIZE,
        b_descriptor_type: USB_DT_DEVICE,
        bcd_usb: 0x0200,
        b_device_class: 0x00,
        b_device_sub_class: 0x00,
        b_device_protocol: 0x00,
        b_max_packet_size0: 0x40,
        id_vendor: MTP_VID,
        id_product: MTP_PID,
        bcd_device: 0x0100,
        i_manufacturer,
        i_product,
        i_serial_number: i_serial,
        b_num_configurations: 0x01,
    }
}

pub fn struct_as_bytes<T>(val: &T) -> &[u8] {
    unsafe { core::slice::from_raw_parts((val as *const T) as *const u8, core::mem::size_of::<T>()) }
}

pub fn build_config_blob(descs: &MtpDescs, speed: UsbDeviceSpeed) -> ([u8; 64], usize) {
    let ss = speed == USB_DEVICE_SPEED_SUPER;
    let mut out = [0u8; 64];
    let mut n = 0usize;

    let parts: [(&[u8], bool); 7] = [
        (struct_as_bytes(&descs.intf), false),
        (struct_as_bytes(&descs.in_ep), false),
        (struct_as_bytes(&K_COMP_BULK), true),
        (struct_as_bytes(&descs.out_ep), false),
        (struct_as_bytes(&K_COMP_BULK), true),
        (struct_as_bytes(&descs.irq_ep), false),
        (struct_as_bytes(&K_COMP_IRQ), true),
    ];

    for (bytes, ss_only) in parts {
        if ss_only && !ss {
            continue;
        }
        out[n..n + bytes.len()].copy_from_slice(bytes);
        n += bytes.len();
    }
    (out, n)
}
