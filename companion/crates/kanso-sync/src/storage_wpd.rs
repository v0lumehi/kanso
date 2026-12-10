//! Native Windows Portable Devices (WPD) MTP backend for Switch 2 (`057E:201D`).
//!
//! Uses Windows' built-in MTP driver via COM (`IPortableDeviceManager` / `IPortableDevice`)
//! so Kanso Companion works out-of-the-box on Windows without replacing the driver with Zadig.

/// Picks the best Switch PnP device ID from a list of WPD PnP device IDs.
///
/// Prefers an exact `VID_057E&PID_201D` match (Switch / Kanso / NS2xUSBDirect / Kai-MTP),
/// falling back to any Nintendo `VID_057E` WPD device.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn pick_switch_pnp_id(ids: &[String]) -> Option<String> {
    if let Some(exact) = ids.iter().find(|id| id.to_ascii_lowercase().contains("vid_057e&pid_201d")) {
        return Some(exact.clone());
    }
    ids.iter().find(|id| id.to_ascii_lowercase().contains("vid_057e")).cloned()
}

/// Picks the SD card root storage object ID from `(object_id, friendly_name)` pairs.
///
/// Prefers storage ID `s10001` (standard Switch SD card MTP storage ID) or a storage
/// whose name mentions `sd`, falling back to the first storage entry.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub fn pick_sd_storage_id(storages: &[(String, String)]) -> Option<String> {
    if let Some((id, _)) = storages.iter().find(|(id, _)| id.eq_ignore_ascii_case("s10001")) {
        return Some(id.clone());
    }
    if let Some((id, _)) = storages.iter().find(|(_, name)| name.to_ascii_lowercase().contains("sd")) {
        return Some(id.clone());
    }
    storages.first().map(|(id, _)| id.clone())
}

#[cfg(target_os = "windows")]
mod imp {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::io::Read;
    use std::mem::ManuallyDrop;

    use windows::Win32::Devices::PortableDevices::{
        IPortableDevice, IPortableDeviceContent, IPortableDeviceKeyCollection, IPortableDeviceManager,
        IPortableDevicePropVariantCollection, IPortableDeviceProperties, IPortableDeviceResources,
        IPortableDeviceValues, PORTABLE_DEVICE_DELETE_NO_RECURSION, PORTABLE_DEVICE_DELETE_WITH_RECURSION,
        PortableDeviceFTM, PortableDeviceKeyCollection, PortableDeviceManager, PortableDevicePropVariantCollection,
        PortableDeviceValues, WPD_CLIENT_MAJOR_VERSION, WPD_CLIENT_MINOR_VERSION, WPD_CLIENT_NAME,
        WPD_CLIENT_REVISION, WPD_CONTENT_TYPE_FOLDER, WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT, WPD_CONTENT_TYPE_GENERIC_FILE,
        WPD_DEVICE_OBJECT_ID, WPD_FUNCTIONAL_CATEGORY_STORAGE, WPD_FUNCTIONAL_OBJECT_CATEGORY, WPD_OBJECT_CONTENT_TYPE,
        WPD_OBJECT_FORMAT, WPD_OBJECT_FORMAT_UNSPECIFIED, WPD_OBJECT_NAME, WPD_OBJECT_ORIGINAL_FILE_NAME,
        WPD_OBJECT_PARENT_ID, WPD_OBJECT_SIZE, WPD_RESOURCE_DEFAULT,
    };
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
        IStream, STGC_DEFAULT, STGM_READ, STREAM_SEEK_SET,
    };
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows_core::{GUID, HRESULT, PCWSTR, PWSTR};

    use super::{pick_sd_storage_id, pick_switch_pnp_id};
    use crate::storage::{DirEntryInfo, StorageBackend, normalize_sd_path};

    #[derive(Clone, Debug)]
    struct WpdEntry {
        id: String,
        name: String,
        is_dir: bool,
        size: u64,
    }

    struct ComGuard {
        should_uninit: bool,
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    fn ensure_com() -> Result<(), String> {
        thread_local! {
            static COM_INIT: Result<ComGuard, HRESULT> = unsafe {
                let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                if hr == S_OK || hr == S_FALSE {
                    Ok(ComGuard { should_uninit: true })
                } else if hr == RPC_E_CHANGED_MODE {
                    Ok(ComGuard { should_uninit: false })
                } else {
                    Err(hr)
                }
            };
        }
        COM_INIT.with(|res| match res {
            Ok(_) => Ok(()),
            Err(hr) => Err(format!("Windows COM init failed ({hr})")),
        })
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn pwstr_to_string_and_free(p: PWSTR) -> String {
        if p.0.is_null() {
            return String::new();
        }
        let s = unsafe { p.to_string().unwrap_or_default() };
        unsafe { CoTaskMemFree(Some(p.0 as *const c_void)) };
        s
    }

    /// Builds a borrowed `VT_LPWSTR` `PROPVARIANT` pointing into `wide` (caller keeps `wide` alive).
    fn make_borrowed_lpwstr_propvariant(wide: &mut [u16]) -> PROPVARIANT {
        PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_LPWSTR,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 { pwszVal: PWSTR(wide.as_mut_ptr()) },
                }),
            },
        }
    }

    fn list_wpd_device_ids() -> Result<Vec<String>, String> {
        ensure_com()?;
        unsafe {
            let mgr: IPortableDeviceManager = CoCreateInstance(&PortableDeviceManager, None, CLSCTX_INPROC_SERVER)
                .map_err(|e| format!("WPD PortableDeviceManager failed: {e}"))?;
            let _ = mgr.RefreshDeviceList();

            let mut count = 0u32;
            mgr.GetDevices(core::ptr::null_mut(), &mut count)
                .map_err(|e| format!("WPD GetDevices count failed: {e}"))?;
            if count == 0 {
                return Ok(Vec::new());
            }

            let mut raw_ids = vec![PWSTR::null(); count as usize];
            let mut got = count;
            mgr.GetDevices(raw_ids.as_mut_ptr(), &mut got)
                .map_err(|e| format!("WPD GetDevices list failed: {e}"))?;
            let take = (got as usize).min(raw_ids.len());
            let mut out = Vec::with_capacity(take);
            for p in raw_ids.into_iter().take(take) {
                let s = pwstr_to_string_and_free(p);
                if !s.is_empty() {
                    out.push(s);
                }
            }
            Ok(out)
        }
    }

    pub fn is_wpd_switch_available() -> bool {
        list_wpd_device_ids().ok().and_then(|ids| pick_switch_pnp_id(&ids)).is_some()
    }

    pub struct WpdMtpBackend {
        _device: IPortableDevice,
        content: IPortableDeviceContent,
        properties: IPortableDeviceProperties,
        resources: IPortableDeviceResources,
        root_id: String,
        dir_ids: HashMap<String, String>,
        dir_entries: HashMap<String, HashMap<String, WpdEntry>>,
    }

    impl WpdMtpBackend {
        pub fn open() -> Result<Self, String> {
            ensure_com()?;
            let ids = list_wpd_device_ids()?;
            let pnp_id = pick_switch_pnp_id(&ids)
                .ok_or_else(|| String::from("Switch 2 USB MTP device (057e:201d) not connected via Windows WPD"))?;

            unsafe {
                let device: IPortableDevice = CoCreateInstance(&PortableDeviceFTM, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| format!("WPD PortableDeviceFTM failed: {e}"))?;
                let client_info: IPortableDeviceValues =
                    CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| format!("WPD PortableDeviceValues failed: {e}"))?;

                let app_name = to_wide("Kanso Companion");
                let _ = client_info.SetStringValue(&WPD_CLIENT_NAME, PCWSTR(app_name.as_ptr()));
                let _ = client_info.SetUnsignedIntegerValue(&WPD_CLIENT_MAJOR_VERSION, 0);
                let _ = client_info.SetUnsignedIntegerValue(&WPD_CLIENT_MINOR_VERSION, 2);
                let _ = client_info.SetUnsignedIntegerValue(&WPD_CLIENT_REVISION, 0);

                let wide_pnp = to_wide(&pnp_id);
                device
                    .Open(PCWSTR(wide_pnp.as_ptr()), &client_info)
                    .map_err(|e| format!("Windows WPD Open failed: {e}"))?;

                let content = device.Content().map_err(|e| format!("WPD Content failed: {e}"))?;
                let properties = content.Properties().map_err(|e| format!("WPD Properties failed: {e}"))?;
                let resources = content.Transfer().map_err(|e| format!("WPD Transfer failed: {e}"))?;

                let root_id = Self::find_sd_root_id(&content, &properties)?;
                let mut dir_ids = HashMap::new();
                dir_ids.insert(String::from("/"), root_id.clone());

                Ok(Self {
                    _device: device,
                    content,
                    properties,
                    resources,
                    root_id,
                    dir_ids,
                    dir_entries: HashMap::new(),
                })
            }
        }

        unsafe fn enum_child_ids(content: &IPortableDeviceContent, parent_id: PCWSTR) -> Result<Vec<String>, String> {
            let enum_objs = unsafe {
                content
                    .EnumObjects(0, parent_id, None)
                    .map_err(|e| format!("WPD EnumObjects failed: {e}"))?
            };
            let mut ids = Vec::new();
            let mut batch = [PWSTR::null(); 64];
            loop {
                let mut fetched = 0u32;
                let hr = unsafe { enum_objs.Next(&mut batch, &mut fetched) };
                if hr.is_err() {
                    return Err(format!("WPD EnumObjects Next failed: {hr}"));
                }
                let n = (fetched as usize).min(batch.len());
                for slot in batch.iter_mut().take(n) {
                    let id = unsafe { pwstr_to_string_and_free(*slot) };
                    *slot = PWSTR::null();
                    if !id.is_empty() {
                        ids.push(id);
                    }
                }
                if hr == S_FALSE || n == 0 {
                    break;
                }
            }
            Ok(ids)
        }

        unsafe fn find_sd_root_id(
            content: &IPortableDeviceContent,
            properties: &IPortableDeviceProperties,
        ) -> Result<String, String> {
            let top_ids = unsafe { Self::enum_child_ids(content, WPD_DEVICE_OBJECT_ID)? };
            if top_ids.is_empty() {
                return Err(String::from("Switch 2 WPD device reported no storage"));
            }

            let keys: IPortableDeviceKeyCollection =
                unsafe { CoCreateInstance(&PortableDeviceKeyCollection, None, CLSCTX_INPROC_SERVER) }
                    .map_err(|e| format!("WPD KeyCollection failed: {e}"))?;
            unsafe {
                let _ = keys.Add(&WPD_OBJECT_NAME);
                let _ = keys.Add(&WPD_OBJECT_CONTENT_TYPE);
                let _ = keys.Add(&WPD_FUNCTIONAL_OBJECT_CATEGORY);
            }

            let mut storages = Vec::new();
            let mut fallback = Vec::new();
            for obj_id in top_ids {
                let wide = to_wide(&obj_id);
                let Ok(vals) = (unsafe { properties.GetValues(PCWSTR(wide.as_ptr()), &keys) }) else {
                    fallback.push((obj_id, String::new()));
                    continue;
                };
                let name = unsafe { vals.GetStringValue(&WPD_OBJECT_NAME) }
                    .map(|p| unsafe { pwstr_to_string_and_free(p) })
                    .unwrap_or_default();
                let ctype = unsafe { vals.GetGuidValue(&WPD_OBJECT_CONTENT_TYPE) }.unwrap_or(GUID::zeroed());
                let cat = unsafe { vals.GetGuidValue(&WPD_FUNCTIONAL_OBJECT_CATEGORY) }.unwrap_or(GUID::zeroed());
                if ctype == WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT && cat == WPD_FUNCTIONAL_CATEGORY_STORAGE {
                    storages.push((obj_id, name));
                } else {
                    fallback.push((obj_id, name));
                }
            }

            let chosen = if !storages.is_empty() {
                pick_sd_storage_id(&storages)
            } else {
                pick_sd_storage_id(&fallback)
            };
            chosen.ok_or_else(|| String::from("Switch 2 WPD SD card storage not found"))
        }

        pub fn ping(&mut self) -> bool {
            if ensure_com().is_err() {
                return false;
            }
            unsafe {
                let Ok(keys) = CoCreateInstance::<_, IPortableDeviceKeyCollection>(
                    &PortableDeviceKeyCollection,
                    None,
                    CLSCTX_INPROC_SERVER,
                ) else {
                    return false;
                };
                let _ = keys.Add(&WPD_OBJECT_NAME);
                let wide = to_wide(&self.root_id);
                self.properties.GetValues(PCWSTR(wide.as_ptr()), &keys).is_ok()
            }
        }

        fn ls_id(&mut self, parent_id: &str) -> Result<&HashMap<String, WpdEntry>, String> {
            ensure_com()?;
            if !self.dir_entries.contains_key(parent_id) {
                let mut map = HashMap::new();
                unsafe {
                    let wide_parent = to_wide(parent_id);
                    let child_ids = Self::enum_child_ids(&self.content, PCWSTR(wide_parent.as_ptr()))?;
                    let keys: IPortableDeviceKeyCollection =
                        CoCreateInstance(&PortableDeviceKeyCollection, None, CLSCTX_INPROC_SERVER)
                            .map_err(|e| format!("WPD KeyCollection failed: {e}"))?;
                    let _ = keys.Add(&WPD_OBJECT_ORIGINAL_FILE_NAME);
                    let _ = keys.Add(&WPD_OBJECT_NAME);
                    let _ = keys.Add(&WPD_OBJECT_SIZE);
                    let _ = keys.Add(&WPD_OBJECT_CONTENT_TYPE);

                    for child_id in child_ids {
                        let wide_child = to_wide(&child_id);
                        let Ok(vals) = self.properties.GetValues(PCWSTR(wide_child.as_ptr()), &keys) else {
                            continue;
                        };
                        let orig = vals
                            .GetStringValue(&WPD_OBJECT_ORIGINAL_FILE_NAME)
                            .map(|p| pwstr_to_string_and_free(p))
                            .unwrap_or_default();
                        let name = if !orig.is_empty() {
                            orig
                        } else {
                            vals.GetStringValue(&WPD_OBJECT_NAME)
                                .map(|p| pwstr_to_string_and_free(p))
                                .unwrap_or_default()
                        };
                        if name.is_empty() {
                            continue;
                        }
                        let size = vals.GetUnsignedLargeIntegerValue(&WPD_OBJECT_SIZE).unwrap_or(0);
                        let ctype = vals.GetGuidValue(&WPD_OBJECT_CONTENT_TYPE).unwrap_or(GUID::zeroed());
                        let is_dir =
                            ctype == WPD_CONTENT_TYPE_FOLDER || ctype == WPD_CONTENT_TYPE_FUNCTIONAL_OBJECT;
                        map.insert(name.clone(), WpdEntry { id: child_id, name, is_dir, size });
                    }
                }
                self.dir_entries.insert(parent_id.to_string(), map);
            }
            Ok(self.dir_entries.get(parent_id).expect("inserted"))
        }

        fn resolve_entry(&mut self, sd_path: &str) -> Result<Option<WpdEntry>, String> {
            let norm = normalize_sd_path(sd_path);
            if norm == "/" {
                return Ok(Some(WpdEntry {
                    id: self.root_id.clone(),
                    name: String::from("/"),
                    is_dir: true,
                    size: 0,
                }));
            }
            let mut cur_id = self.root_id.clone();
            let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
            for (idx, part) in parts.iter().enumerate() {
                let hit = self.ls_id(&cur_id)?.get(*part).cloned();
                let Some(info) = hit else {
                    return Ok(None);
                };
                if idx + 1 == parts.len() {
                    return Ok(Some(info));
                }
                if !info.is_dir {
                    return Ok(None);
                }
                cur_id = info.id;
            }
            Ok(None)
        }

        fn ensure_dir_id(&mut self, sd_path: &str) -> Result<String, String> {
            let norm = normalize_sd_path(sd_path);
            if let Some(id) = self.dir_ids.get(&norm) {
                return Ok(id.clone());
            }
            let mut cur_path = String::from("/");
            let mut cur_id = self.root_id.clone();
            for part in norm.split('/').filter(|s| !s.is_empty()) {
                cur_path = if cur_path == "/" { format!("/{part}") } else { format!("{cur_path}/{part}") };
                if let Some(id) = self.dir_ids.get(&cur_path) {
                    cur_id = id.clone();
                    continue;
                }
                let existing = self.ls_id(&cur_id)?.get(part).cloned();
                if let Some(info) = existing {
                    if !info.is_dir {
                        return Err(format!("Expected directory at {cur_path}"));
                    }
                    cur_id = info.id;
                } else {
                    let new_id = self.create_folder(&cur_id, part)?;
                    if let Some(m) = self.dir_entries.get_mut(&cur_id) {
                        m.insert(
                            part.to_string(),
                            WpdEntry { id: new_id.clone(), name: part.to_string(), is_dir: true, size: 0 },
                        );
                    }
                    self.dir_entries.insert(new_id.clone(), HashMap::new());
                    cur_id = new_id;
                }
                self.dir_ids.insert(cur_path.clone(), cur_id.clone());
            }
            Ok(cur_id)
        }

        fn create_folder(&self, parent_id: &str, name: &str) -> Result<String, String> {
            ensure_com()?;
            unsafe {
                let vals: IPortableDeviceValues =
                    CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| format!("WPD PortableDeviceValues failed: {e}"))?;
                let wide_parent = to_wide(parent_id);
                let wide_name = to_wide(name);
                vals.SetStringValue(&WPD_OBJECT_PARENT_ID, PCWSTR(wide_parent.as_ptr()))
                    .map_err(|e| format!("WPD SetStringValue parent failed: {e}"))?;
                vals.SetStringValue(&WPD_OBJECT_NAME, PCWSTR(wide_name.as_ptr()))
                    .map_err(|e| format!("WPD SetStringValue name failed: {e}"))?;
                vals.SetStringValue(&WPD_OBJECT_ORIGINAL_FILE_NAME, PCWSTR(wide_name.as_ptr()))
                    .map_err(|e| format!("WPD SetStringValue orig failed: {e}"))?;
                vals.SetGuidValue(&WPD_OBJECT_CONTENT_TYPE, &WPD_CONTENT_TYPE_FOLDER)
                    .map_err(|e| format!("WPD SetGuidValue folder failed: {e}"))?;

                let mut new_id = PWSTR::null();
                self.content
                    .CreateObjectWithPropertiesOnly(&vals, &mut new_id)
                    .map_err(|e| format!("WPD CreateFolder {name} failed: {e}"))?;
                let id = pwstr_to_string_and_free(new_id);
                if id.is_empty() {
                    return Err(format!("WPD CreateFolder {name} returned empty object ID"));
                }
                Ok(id)
            }
        }

        fn open_read_stream(&self, obj_id: &str) -> Result<(IStream, usize), String> {
            ensure_com()?;
            unsafe {
                let wide_id = to_wide(obj_id);
                let mut opt_buf = 0u32;
                let mut stream: Option<IStream> = None;
                self.resources
                    .GetStream(PCWSTR(wide_id.as_ptr()), &WPD_RESOURCE_DEFAULT, STGM_READ.0, &mut opt_buf, &mut stream)
                    .map_err(|e| format!("WPD GetStream failed: {e}"))?;
                let stream = stream.ok_or_else(|| String::from("WPD GetStream returned null IStream"))?;
                let chunk = usize::try_from(opt_buf).unwrap_or(262_144).clamp(65_536, 1_048_576);
                Ok((stream, chunk))
            }
        }

        fn delete_object_id(&self, obj_id: &str, recursive: bool) -> Result<(), String> {
            ensure_com()?;
            unsafe {
                let list: IPortableDevicePropVariantCollection =
                    CoCreateInstance(&PortableDevicePropVariantCollection, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| format!("WPD PropVariantCollection failed: {e}"))?;
                let mut wide = to_wide(obj_id);
                let pv = make_borrowed_lpwstr_propvariant(&mut wide);
                list.Add(&pv).map_err(|e| format!("WPD PropVariantCollection Add failed: {e}"))?;
                let opts = if recursive {
                    PORTABLE_DEVICE_DELETE_WITH_RECURSION.0 as u32
                } else {
                    PORTABLE_DEVICE_DELETE_NO_RECURSION.0 as u32
                };
                self.content
                    .Delete(opts, &list, core::ptr::null_mut())
                    .map_err(|e| format!("WPD Delete {obj_id} failed: {e}"))
            }
        }

        pub fn remove_file(&mut self, sd_path: &str) -> Result<bool, String> {
            let norm = normalize_sd_path(sd_path);
            let (parent_dir, name) = norm
                .rsplit_once('/')
                .map(|(d, f)| (if d.is_empty() { "/" } else { d }, f))
                .ok_or_else(|| format!("Invalid SD path: {sd_path}"))?;
            let Some(parent) = self.resolve_entry(parent_dir)? else {
                return Ok(false);
            };
            let Some(entry) = self.ls_id(&parent.id)?.get(name).cloned() else {
                return Ok(false);
            };
            if entry.is_dir {
                return Err(format!("{sd_path} is a directory"));
            }
            self.delete_object_id(&entry.id, false)?;
            if let Some(m) = self.dir_entries.get_mut(&parent.id) {
                m.remove(name);
            }
            Ok(true)
        }

        pub fn remove_dir_all(&mut self, sd_path: &str) -> Result<bool, String> {
            let norm = normalize_sd_path(sd_path);
            let (parent_dir, name) = norm
                .rsplit_once('/')
                .map(|(d, f)| (if d.is_empty() { "/" } else { d }, f))
                .ok_or_else(|| format!("Invalid SD path: {sd_path}"))?;
            if name.is_empty() {
                return Err(format!("{sd_path} is the root of the card"));
            }
            let Some(parent) = self.resolve_entry(parent_dir)? else {
                return Ok(false);
            };
            let Some(entry) = self.ls_id(&parent.id)?.get(name).cloned() else {
                return Ok(false);
            };
            if !entry.is_dir {
                return Err(format!("{sd_path} is a file"));
            }
            if self.delete_object_id(&entry.id, true).is_err() {
                self.delete_children_recursively(&entry.id)?;
                self.delete_object_id(&entry.id, false)?;
            }
            if let Some(m) = self.dir_entries.get_mut(&parent.id) {
                m.remove(name);
            }
            self.dir_entries.remove(&entry.id);
            self.dir_ids.retain(|k, _| k != &norm && !k.starts_with(&format!("{norm}/")));
            Ok(true)
        }

        fn delete_children_recursively(&mut self, dir_id: &str) -> Result<(), String> {
            let children: Vec<WpdEntry> = self.ls_id(dir_id)?.values().cloned().collect();
            for child in children {
                if child.is_dir {
                    self.delete_children_recursively(&child.id)?;
                }
                self.delete_object_id(&child.id, false)?;
            }
            Ok(())
        }
    }

    impl StorageBackend for WpdMtpBackend {
        fn device_label(&self) -> String {
            String::from("Switch 2 (USB MTP)")
        }

        fn is_usb(&self) -> bool {
            true
        }

        fn exists(&mut self, sd_path: &str) -> bool {
            matches!(self.resolve_entry(sd_path), Ok(Some(_)))
        }

        fn file_size(&mut self, sd_path: &str) -> Option<u64> {
            let info = self.resolve_entry(sd_path).ok().flatten()?;
            if info.is_dir { None } else { Some(info.size) }
        }

        fn read_file(&mut self, sd_path: &str) -> Result<Vec<u8>, String> {
            let info = self.resolve_entry(sd_path)?.ok_or_else(|| format!("Not found on Switch 2: {sd_path}"))?;
            let (stream, chunk_sz) = self.open_read_stream(&info.id)?;
            let mut out = Vec::with_capacity(usize::try_from(info.size).unwrap_or(0).min(16 * 1024 * 1024));
            let mut buf = vec![0u8; chunk_sz];
            loop {
                let mut cb_read = 0u32;
                let hr = unsafe { stream.Read(buf.as_mut_ptr() as *mut c_void, buf.len() as u32, Some(&mut cb_read)) };
                if hr.is_err() {
                    return Err(format!("WPD Read {sd_path} failed: {hr}"));
                }
                if cb_read == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..cb_read as usize]);
            }
            Ok(out)
        }

        fn read_range(&mut self, sd_path: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
            if len == 0 {
                return Ok(Vec::new());
            }
            let info = self.resolve_entry(sd_path)?.ok_or_else(|| format!("Not found on Switch 2: {sd_path}"))?;
            if info.size > 0 && offset >= info.size {
                return Ok(Vec::new());
            }
            let (stream, chunk_sz) = self.open_read_stream(&info.id)?;
            if offset > 0 {
                let seek_ok = i64::try_from(offset)
                    .ok()
                    .is_some_and(|off| unsafe { stream.Seek(off, STREAM_SEEK_SET, None) }.is_ok());
                if !seek_ok {
                    let mut left = offset;
                    let mut skip_buf = vec![0u8; chunk_sz];
                    while left > 0 {
                        let want = (left as usize).min(skip_buf.len()) as u32;
                        let mut cb_read = 0u32;
                        let hr = unsafe {
                            stream.Read(skip_buf.as_mut_ptr() as *mut c_void, want, Some(&mut cb_read))
                        };
                        if hr.is_err() {
                            return Err(format!("WPD Seek/Read {sd_path} failed: {hr}"));
                        }
                        if cb_read == 0 {
                            return Ok(Vec::new());
                        }
                        left -= u64::from(cb_read);
                    }
                }
            }

            let target = if info.size > 0 {
                len.min(usize::try_from(info.size - offset).unwrap_or(len))
            } else {
                len
            };
            let mut out = Vec::with_capacity(target);
            let mut buf = vec![0u8; target.min(chunk_sz)];
            while out.len() < target {
                let want = (target - out.len()).min(buf.len()) as u32;
                let mut cb_read = 0u32;
                let hr = unsafe { stream.Read(buf.as_mut_ptr() as *mut c_void, want, Some(&mut cb_read)) };
                if hr.is_err() {
                    return Err(format!("WPD ReadRange {sd_path} failed: {hr}"));
                }
                if cb_read == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..cb_read as usize]);
            }
            Ok(out)
        }

        fn mkdir_all(&mut self, sd_path: &str) -> Result<(), String> {
            self.ensure_dir_id(sd_path).map(|_| ())
        }

        fn list_dir(&mut self, sd_path: &str) -> Result<Vec<DirEntryInfo>, String> {
            let info = self.resolve_entry(sd_path)?.ok_or_else(|| format!("Directory missing: {sd_path}"))?;
            Ok(self
                .ls_id(&info.id)?
                .values()
                .map(|e| DirEntryInfo { name: e.name.clone(), is_dir: e.is_dir, size: e.size, handle: 0 })
                .collect())
        }

        fn write_file_bytes(&mut self, sd_path: &str, data: &[u8]) -> Result<(), String> {
            let mut cursor = std::io::Cursor::new(data);
            let mut noop = |_, _| {};
            self.write_file_from_reader(sd_path, data.len() as u64, &mut cursor, &mut noop)
        }

        fn write_file_from_reader(
            &mut self,
            sd_path: &str,
            size: u64,
            reader: &mut dyn Read,
            on_progress: &mut dyn FnMut(u64, u64),
        ) -> Result<(), String> {
            ensure_com()?;
            let norm = normalize_sd_path(sd_path);
            let (parent_dir, name) = norm
                .rsplit_once('/')
                .map(|(d, f)| (if d.is_empty() { "/" } else { d }, f))
                .ok_or_else(|| format!("Invalid SD path: {sd_path}"))?;
            let parent_id = self.ensure_dir_id(parent_dir)?;

            if let Some(existing) = self.ls_id(&parent_id)?.get(name).cloned() {
                self.delete_object_id(&existing.id, existing.is_dir)?;
                if let Some(m) = self.dir_entries.get_mut(&parent_id) {
                    m.remove(name);
                }
            }

            let (stream, chunk_sz) = unsafe {
                let vals: IPortableDeviceValues =
                    CoCreateInstance(&PortableDeviceValues, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| format!("WPD PortableDeviceValues failed: {e}"))?;
                let wide_parent = to_wide(&parent_id);
                let wide_name = to_wide(name);
                vals.SetStringValue(&WPD_OBJECT_PARENT_ID, PCWSTR(wide_parent.as_ptr()))
                    .map_err(|e| format!("WPD SetStringValue parent failed: {e}"))?;
                vals.SetStringValue(&WPD_OBJECT_NAME, PCWSTR(wide_name.as_ptr()))
                    .map_err(|e| format!("WPD SetStringValue name failed: {e}"))?;
                vals.SetStringValue(&WPD_OBJECT_ORIGINAL_FILE_NAME, PCWSTR(wide_name.as_ptr()))
                    .map_err(|e| format!("WPD SetStringValue orig failed: {e}"))?;
                vals.SetUnsignedLargeIntegerValue(&WPD_OBJECT_SIZE, size)
                    .map_err(|e| format!("WPD SetUnsignedLargeIntegerValue size failed: {e}"))?;
                vals.SetGuidValue(&WPD_OBJECT_CONTENT_TYPE, &WPD_CONTENT_TYPE_GENERIC_FILE)
                    .map_err(|e| format!("WPD SetGuidValue content_type failed: {e}"))?;
                vals.SetGuidValue(&WPD_OBJECT_FORMAT, &WPD_OBJECT_FORMAT_UNSPECIFIED)
                    .map_err(|e| format!("WPD SetGuidValue format failed: {e}"))?;

                let mut stream: Option<IStream> = None;
                let mut opt_buf = 0u32;
                let mut cookie = PWSTR::null();
                self.content
                    .CreateObjectWithPropertiesAndData(&vals, &mut stream, &mut opt_buf, &mut cookie)
                    .map_err(|e| format!("WPD CreateObject {norm} failed: {e}"))?;
                if !cookie.0.is_null() {
                    CoTaskMemFree(Some(cookie.0 as *const c_void));
                }
                let stream = stream.ok_or_else(|| format!("WPD CreateObject {norm} returned null IStream"))?;
                let chunk = usize::try_from(opt_buf).unwrap_or(262_144).clamp(65_536, 1_048_576);
                (stream, chunk)
            };

            let mut buf = vec![0u8; chunk_sz];
            let mut sent = 0u64;
            loop {
                let n = read_full_or_eof(reader, &mut buf)?;
                if n == 0 {
                    break;
                }
                let mut off = 0usize;
                while off < n {
                    let mut written = 0u32;
                    let hr = unsafe {
                        stream.Write(buf[off..n].as_ptr() as *const c_void, (n - off) as u32, Some(&mut written))
                    };
                    if hr.is_err() {
                        return Err(format!("WPD Write {norm} failed: {hr}"));
                    }
                    if written == 0 {
                        return Err(format!("WPD Write {norm} wrote 0 bytes"));
                    }
                    off += written as usize;
                }
                sent += n as u64;
                on_progress(sent, size);
            }

            if sent != size {
                return Err(format!("Short read during WPD upload: {sent} != {size}"));
            }

            unsafe { stream.Commit(STGC_DEFAULT) }.map_err(|e| format!("WPD Commit {norm} failed: {e}"))?;
            self.dir_entries.remove(&parent_id);
            Ok(())
        }
    }

    fn read_full_or_eof(reader: &mut dyn Read, buf: &mut [u8]) -> Result<usize, String> {
        let mut filled = 0usize;
        while filled < buf.len() {
            match reader.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("Read stream failed: {e}")),
            }
        }
        Ok(filled)
    }
}

#[cfg(target_os = "windows")]
pub use imp::{WpdMtpBackend, is_wpd_switch_available};

#[cfg(test)]
mod tests {
    use super::{pick_sd_storage_id, pick_switch_pnp_id};

    #[test]
    fn pick_switch_pnp_id_prefers_exact_mtp_pid_then_nintendo_vid() {
        let ids = vec![
            String::from(r"\\?\usb#vid_046d&pid_c52b#1234"),
            String::from(r"\\?\usb#vid_057e&pid_2000#abcd"),
            String::from(r"\\?\USB#VID_057E&PID_201D#SERIAL01"),
        ];
        assert_eq!(pick_switch_pnp_id(&ids).as_deref(), Some(r"\\?\USB#VID_057E&PID_201D#SERIAL01"));

        let fallback = vec![
            String::from(r"\\?\usb#vid_1234&pid_5678#00"),
            String::from(r"\\?\usb#vid_057e&pid_3000#99"),
        ];
        assert_eq!(pick_switch_pnp_id(&fallback).as_deref(), Some(r"\\?\usb#vid_057e&pid_3000#99"));

        assert_eq!(pick_switch_pnp_id(&[String::from(r"\\?\usb#vid_1234&pid_5678#00")]), None);
    }

    #[test]
    fn pick_sd_storage_id_prefers_s10001_or_sd_name() {
        let s = vec![
            (String::from("s20001"), String::from("NAND")),
            (String::from("s10001"), String::from("MicroSD")),
        ];
        assert_eq!(pick_sd_storage_id(&s).as_deref(), Some("s10001"));

        let by_name = vec![
            (String::from("stor0"), String::from("Internal")),
            (String::from("stor1"), String::from("SD Card")),
        ];
        assert_eq!(pick_sd_storage_id(&by_name).as_deref(), Some("stor1"));

        let first_only = vec![(String::from("storA"), String::from("Main"))];
        assert_eq!(pick_sd_storage_id(&first_only).as_deref(), Some("storA"));
    }
}
