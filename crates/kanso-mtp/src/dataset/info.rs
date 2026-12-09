//! The MTP datasets the responder sends: `DeviceInfo`, `StorageInfo`, `ObjectInfo`, `ObjectPropDesc`.

use super::*;

/// MTP `DeviceInfo` dataset (`GetDeviceInfo`, `0x1001`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub standard_version: u16,
    pub vendor_extension_id: u32,
    pub vendor_extension_version: u16,
    pub vendor_extension_desc: String,
    pub functional_mode: u16,
    pub operations_supported: Vec<u16>,
    pub events_supported: Vec<u16>,
    pub device_properties_supported: Vec<u16>,
    pub capture_formats: Vec<u16>,
    pub playback_formats: Vec<u16>,
    pub manufacturer: String,
    pub model: String,
    pub device_version: String,
    pub serial_number: String,
}

impl DeviceInfo {
    pub fn with_identity(manufacturer: &str, model: &str, version: &str, serial: &str) -> Self {
        Self {
            standard_version: 100,
            vendor_extension_id: 6,
            vendor_extension_version: 100,
            vendor_extension_desc: String::from("microsoft.com: 1.0; android.com: 1.0;"),
            functional_mode: 0,
            operations_supported: SUPPORTED_OPS.to_vec(),
            events_supported: Vec::new(),
            device_properties_supported: SUPPORTED_DEVICE_PROPS.to_vec(),
            capture_formats: Vec::new(),
            playback_formats: SUPPORTED_FORMATS.to_vec(),
            manufacturer: String::from(manufacturer),
            model: String::from(model),
            device_version: String::from(version),
            serial_number: String::from(serial),
        }
    }
    pub fn encode(&self, b: &mut DatasetBuf) {
        b.write_u16(self.standard_version);
        b.write_u32(self.vendor_extension_id);
        b.write_u16(self.vendor_extension_version);
        b.write_str(&self.vendor_extension_desc);
        b.write_u16(self.functional_mode);
        for arr in [
            &self.operations_supported,
            &self.events_supported,
            &self.device_properties_supported,
            &self.capture_formats,
            &self.playback_formats,
        ] {
            b.write_arr16(arr);
        }
        for s in [&self.manufacturer, &self.model, &self.device_version, &self.serial_number] {
            b.write_str(s);
        }
    }
    pub fn to_vec(&self) -> Vec<u8> {
        let mut b = DatasetBuf::with_capacity(256);
        self.encode(&mut b);
        b.into_vec()
    }
    pub fn parse(data: &[u8]) -> Result<Self, DatasetError> {
        let mut r = DatasetReader::new(data);
        Ok(Self {
            standard_version: r.read_u16()?,
            vendor_extension_id: r.read_u32()?,
            vendor_extension_version: r.read_u16()?,
            vendor_extension_desc: r.read_str()?,
            functional_mode: r.read_u16()?,
            operations_supported: r.read_arr16()?,
            events_supported: r.read_arr16()?,
            device_properties_supported: r.read_arr16()?,
            capture_formats: r.read_arr16()?,
            playback_formats: r.read_arr16()?,
            manufacturer: r.read_str()?,
            model: r.read_str()?,
            device_version: r.read_str()?,
            serial_number: r.read_str()?,
        })
    }
}

/// MTP `StorageInfo` dataset (`GetStorageInfo`, `0x1005`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StorageInfo {
    pub storage_type: u16,
    pub filesystem_type: u16,
    pub access_capability: u16,
    pub max_capacity: u64,
    pub free_space_bytes: u64,
    pub free_space_objects: u32,
    pub storage_description: String,
    pub volume_identifier: String,
}

impl StorageInfo {
    pub fn removable_ram(max_capacity: u64, free_space_bytes: u64, desc: &str) -> Self {
        Self {
            storage_type: 0x0004,
            filesystem_type: 0x0002,
            access_capability: 0x0000,
            max_capacity,
            free_space_bytes,
            free_space_objects: 0xFFFF_FFFF,
            storage_description: String::from(desc),
            volume_identifier: String::new(),
        }
    }
    pub fn encode(&self, b: &mut DatasetBuf) {
        b.write_u16(self.storage_type);
        b.write_u16(self.filesystem_type);
        b.write_u16(self.access_capability);
        b.write_u64(self.max_capacity);
        b.write_u64(self.free_space_bytes);
        b.write_u32(self.free_space_objects);
        b.write_str(&self.storage_description);
        b.write_str(&self.volume_identifier);
    }
    pub fn to_vec(&self) -> Vec<u8> {
        let mut b = DatasetBuf::with_capacity(64);
        self.encode(&mut b);
        b.into_vec()
    }
    pub fn parse(data: &[u8]) -> Result<Self, DatasetError> {
        let mut r = DatasetReader::new(data);
        Ok(Self {
            storage_type: r.read_u16()?,
            filesystem_type: r.read_u16()?,
            access_capability: r.read_u16()?,
            max_capacity: r.read_u64()?,
            free_space_bytes: r.read_u64()?,
            free_space_objects: r.read_u32()?,
            storage_description: r.read_str()?,
            volume_identifier: r.read_str()?,
        })
    }
}

/// MTP `ObjectInfo` dataset (`GetObjectInfo` / `SendObjectInfo`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectInfo {
    pub storage_id: u32,
    pub object_format: u16,
    pub protection_status: u16,
    pub object_compressed_size: u32,
    pub thumb_format: u16,
    pub thumb_compressed_size: u32,
    pub thumb_pix_width: u32,
    pub thumb_pix_height: u32,
    pub image_pix_width: u32,
    pub image_pix_height: u32,
    pub image_bit_depth: u32,
    pub parent_object: u32,
    pub association_type: u16,
    pub association_desc: u32,
    pub sequence_number: u32,
    pub filename: String,
    pub capture_date: String,
    pub modification_date: String,
    pub keywords: String,
}

impl ObjectInfo {
    pub fn new_entry(storage_id: u32, parent_mtp: u32, filename: &str, size: u64, is_dir: bool, date: &str) -> Self {
        Self {
            storage_id,
            object_format: if is_dir { 0x3001 } else { 0x3000 },
            object_compressed_size: if is_dir {
                0
            } else if size >= 0xFFFF_FFFF {
                0xFFFF_FFFF
            } else {
                size as u32
            },
            parent_object: parent_mtp,
            association_type: if is_dir { 0x0001 } else { 0x0000 },
            filename: String::from(filename),
            capture_date: String::from(date),
            modification_date: String::from(date),
            ..Self::default()
        }
    }

    pub fn encode(&self, b: &mut DatasetBuf) {
        b.write_u32(self.storage_id);
        b.write_u16(self.object_format);
        b.write_u16(self.protection_status);
        b.write_u32(self.object_compressed_size);
        b.write_u16(self.thumb_format);
        for v in [
            self.thumb_compressed_size,
            self.thumb_pix_width,
            self.thumb_pix_height,
            self.image_pix_width,
            self.image_pix_height,
            self.image_bit_depth,
            self.parent_object,
        ] {
            b.write_u32(v);
        }
        b.write_u16(self.association_type);
        b.write_u32(self.association_desc);
        b.write_u32(self.sequence_number);
        for s in [&self.filename, &self.capture_date, &self.modification_date, &self.keywords] {
            b.write_str(s);
        }
    }

    pub fn to_vec(&self) -> Vec<u8> {
        let mut b = DatasetBuf::with_capacity(128);
        self.encode(&mut b);
        b.into_vec()
    }

    pub fn parse(data: &[u8]) -> Result<Self, DatasetError> {
        let mut r = DatasetReader::new(data);
        Ok(Self {
            storage_id: r.read_u32()?,
            object_format: r.read_u16()?,
            protection_status: r.read_u16()?,
            object_compressed_size: r.read_u32()?,
            thumb_format: r.read_u16()?,
            thumb_compressed_size: r.read_u32()?,
            thumb_pix_width: r.read_u32()?,
            thumb_pix_height: r.read_u32()?,
            image_pix_width: r.read_u32()?,
            image_pix_height: r.read_u32()?,
            image_bit_depth: r.read_u32()?,
            parent_object: r.read_u32()?,
            association_type: r.read_u16()?,
            association_desc: r.read_u32()?,
            sequence_number: r.read_u32()?,
            filename: r.read_str()?,
            capture_date: r.read_str()?,
            modification_date: r.read_str()?,
            keywords: r.read_str()?,
        })
    }
}

/// MTP `ObjectPropDesc` dataset (`GetObjectPropDesc`, `0x9802`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObjectPropDesc {
    pub prop_code: u16,
    pub data_type: DataType,
    pub get_set: u8,
    pub default_value: PropValue,
    pub group_code: u32,
    pub form_flag: u8,
}

impl ObjectPropDesc {
    pub fn for_prop(prop: ObjectProp) -> Self {
        let data_type = prop.data_type();
        Self {
            prop_code: prop as u16,
            data_type,
            get_set: u8::from(prop == ObjectProp::ObjectFileName),
            default_value: PropValue::default_for(data_type),
            group_code: 0,
            form_flag: if matches!(prop, ObjectProp::DateCreated | ObjectProp::DateModified) { 0x03 } else { 0x00 },
        }
    }

    pub fn encode(&self, b: &mut DatasetBuf) {
        b.write_u16(self.prop_code);
        b.write_u16(self.data_type as u16);
        b.write_u8(self.get_set);
        self.default_value.encode(b);
        b.write_u32(self.group_code);
        b.write_u8(self.form_flag);
    }

    pub fn to_vec(&self) -> Vec<u8> {
        let mut b = DatasetBuf::with_capacity(32);
        self.encode(&mut b);
        b.into_vec()
    }

    pub fn parse(data: &[u8]) -> Result<Self, DatasetError> {
        let mut r = DatasetReader::new(data);
        let prop_code = r.read_u16()?;
        let raw_dt = r.read_u16()?;
        let data_type = DataType::from_u16(raw_dt).ok_or(DatasetError::InvalidDataType(raw_dt))?;
        Ok(Self {
            prop_code,
            data_type,
            get_set: r.read_u8()?,
            default_value: PropValue::parse(data_type, &mut r)?,
            group_code: r.read_u32()?,
            form_flag: r.read_u8()?,
        })
    }
}
