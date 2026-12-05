use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use futures_lite::future::block_on;
use nusb::transfer::{RequestBuffer, TransferError};
use nusb::Interface;

pub const SWITCH_MTP_VID: u16 = 0x057E;
pub const SWITCH_MTP_PID: u16 = 0x201D;
const STORAGE_ID: u32 = 0x0001_0001;
const ROOT_HANDLE: u32 = 0xFFFF_FFFF;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntryInfo {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub handle: u32,
}

pub trait StorageBackend {
    fn device_label(&self) -> String;
    fn is_usb(&self) -> bool;
    fn exists(&mut self, sd_path: &str) -> bool;
    fn file_size(&mut self, sd_path: &str) -> Option<u64>;
    fn read_file(&mut self, sd_path: &str) -> Result<Vec<u8>, String>;
    fn read_range(&mut self, sd_path: &str, offset: u64, len: usize) -> Result<Vec<u8>, String>;
    fn mkdir_all(&mut self, sd_path: &str) -> Result<(), String>;
    fn list_dir(&mut self, sd_path: &str) -> Result<Vec<DirEntryInfo>, String>;
    fn write_file_bytes(&mut self, sd_path: &str, data: &[u8]) -> Result<(), String>;
    fn write_file_from_reader(
        &mut self,
        sd_path: &str,
        size: u64,
        reader: &mut dyn Read,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String>;
}

pub fn normalize_sd_path(path: &str) -> String {
    let trimmed = path.trim().trim_start_matches("sdmc:");
    let parts: Vec<&str> = trimmed
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if parts.is_empty() {
        String::from("/")
    } else {
        format!("/{}", parts.join("/"))
    }
}

pub struct SdCardBackend {
    root: PathBuf,
    label: String,
}

impl SdCardBackend {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, String> {
        let r = root.as_ref().to_path_buf();
        if !r.is_dir() {
            return Err(format!("Not a directory: {}", r.display()));
        }
        let label = r
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(|s| format!("SD Card ({s})"))
            .unwrap_or_else(|| format!("SD Card ({})", r.display()));
        Ok(Self { root: r, label })
    }

    pub fn root_path(&self) -> &Path {
        &self.root
    }

    fn resolve_fs(&self, sd_path: &str) -> PathBuf {
        let norm = normalize_sd_path(sd_path);
        let rel = norm.trim_start_matches('/');
        if rel.is_empty() {
            self.root.clone()
        } else {
            self.root.join(rel)
        }
    }
}

impl StorageBackend for SdCardBackend {
    fn device_label(&self) -> String {
        self.label.clone()
    }

    fn is_usb(&self) -> bool {
        false
    }

    fn exists(&mut self, sd_path: &str) -> bool {
        self.resolve_fs(sd_path).exists()
    }

    fn file_size(&mut self, sd_path: &str) -> Option<u64> {
        std::fs::metadata(self.resolve_fs(sd_path))
            .ok()
            .map(|m| m.len())
    }

    fn read_file(&mut self, sd_path: &str) -> Result<Vec<u8>, String> {
        let p = self.resolve_fs(sd_path);
        std::fs::read(&p).map_err(|e| format!("Read {}: {e}", p.display()))
    }

    fn read_range(&mut self, sd_path: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        use std::io::{Read, Seek, SeekFrom};
        let p = self.resolve_fs(sd_path);
        let mut f = std::fs::File::open(&p).map_err(|e| format!("Read {}: {e}", p.display()))?;
        f.seek(SeekFrom::Start(offset))
            .map_err(|e| format!("Seek {}: {e}", p.display()))?;
        let mut buf = vec![0u8; len];
        let mut filled = 0;
        while filled < len {
            match f.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(format!("Read {}: {e}", p.display())),
            }
        }
        buf.truncate(filled);
        Ok(buf)
    }

    fn mkdir_all(&mut self, sd_path: &str) -> Result<(), String> {
        let p = self.resolve_fs(sd_path);
        std::fs::create_dir_all(&p).map_err(|e| format!("Mkdir {}: {e}", p.display()))
    }

    fn list_dir(&mut self, sd_path: &str) -> Result<Vec<DirEntryInfo>, String> {
        let p = self.resolve_fs(sd_path);
        let rd = std::fs::read_dir(&p).map_err(|e| format!("ReadDir {}: {e}", p.display()))?;
        let mut out = Vec::new();
        for entry in rd.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            out.push(DirEntryInfo {
                name,
                is_dir: meta.is_dir(),
                size: meta.len(),
                handle: 0,
            });
        }
        Ok(out)
    }

    fn write_file_bytes(&mut self, sd_path: &str, data: &[u8]) -> Result<(), String> {
        let p = self.resolve_fs(sd_path);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Mkdir {}: {e}", parent.display()))?;
        }
        std::fs::write(&p, data).map_err(|e| format!("Write {}: {e}", p.display()))
    }

    fn write_file_from_reader(
        &mut self,
        sd_path: &str,
        size: u64,
        reader: &mut dyn Read,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        let p = self.resolve_fs(sd_path);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Mkdir {}: {e}", parent.display()))?;
        }
        let mut out = std::fs::File::create(&p).map_err(|e| format!("Create {}: {e}", p.display()))?;
        let mut buf = vec![0u8; 512 * 1024];
        let mut written = 0u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|e| format!("Read source: {e}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("Write {}: {e}", p.display()))?;
            written += n as u64;
            on_progress(written, size);
        }
        out.flush().map_err(|e| format!("Flush {}: {e}", p.display()))?;
        Ok(())
    }
}

pub fn looks_like_switch_sd(path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }
    ["kaihen", "switch", "games", "Nintendo", "atmosphere"]
        .iter()
        .any(|d| path.join(d).is_dir())
}

pub fn detect_sd_mounts() -> Vec<PathBuf> {
    let mut found = Vec::new();
    #[cfg(target_os = "macos")]
    if let Ok(rd) = std::fs::read_dir("/Volumes") {
        for e in rd.flatten() {
            let p = e.path();
            if looks_like_switch_sd(&p) {
                found.push(p);
            }
        }
    }
    #[cfg(target_os = "linux")]
    for root in ["/media", "/run/media", "/mnt"] {
        if let Ok(rd) = std::fs::read_dir(root) {
            for e in rd.flatten() {
                let p = e.path();
                if looks_like_switch_sd(&p) {
                    found.push(p);
                } else if p.is_dir() {
                    if let Ok(sub) = std::fs::read_dir(&p) {
                        for se in sub.flatten() {
                            if looks_like_switch_sd(&se.path()) {
                                found.push(se.path());
                            }
                        }
                    }
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    for letter in b'D'..=b'Z' {
        let p = PathBuf::from(format!("{}:\\", letter as char));
        if looks_like_switch_sd(&p) {
            found.push(p);
        }
    }
    found
}

pub fn is_usb_mtp_available() -> bool {
    nusb::list_devices()
        .map(|devs| {
            devs.into_iter()
                .any(|d| d.vendor_id() == SWITCH_MTP_VID && d.product_id() == SWITCH_MTP_PID)
        })
        .unwrap_or(false)
}

pub struct UsbMtpBackend {
    intf: Interface,
    ep_out: u8,
    ep_in: u8,
    max_packet: usize,
    tid: u32,
    speed_label: String,
    dir_handles: HashMap<String, u32>,
    dir_entries: HashMap<u32, HashMap<String, DirEntryInfo>>,
}

impl UsbMtpBackend {
    pub fn open() -> Result<Self, String> {
        let info = nusb::list_devices()
            .map_err(|e| format!("USB enumeration failed: {e}"))?
            .find(|d| d.vendor_id() == SWITCH_MTP_VID && d.product_id() == SWITCH_MTP_PID)
            .ok_or_else(|| String::from("Switch 2 USB MTP device (057e:201d) not connected"))?;

        let speed_label = match info.speed() {
            Some(nusb::Speed::Super) | Some(nusb::Speed::SuperPlus) => String::from("USB 3.0"),
            _ => String::from("USB 2.0"),
        };

        let dev = info
            .open()
            .map_err(|e| format!("Cannot open Switch 2 USB device: {e}"))?;

        let (intf_num, ep_out, ep_in, max_packet) = {
            let cfg = dev
                .active_configuration()
                .map_err(|e| format!("No active USB configuration: {e}"))?;
            let mut found = None;
            for ig in cfg.interfaces() {
                for alt in ig.alt_settings() {
                    let mut bulk_in = None;
                    let mut bulk_out = None;
                    let mut mps = 512usize;
                    for ep in alt.endpoints() {
                        if ep.transfer_type() == nusb::transfer::EndpointType::Bulk {
                            match ep.direction() {
                                nusb::transfer::Direction::In => {
                                    bulk_in = Some(ep.address());
                                    mps = mps.max(ep.max_packet_size());
                                }
                                nusb::transfer::Direction::Out => {
                                    bulk_out = Some(ep.address());
                                    mps = mps.max(ep.max_packet_size());
                                }
                            }
                        }
                    }
                    if let (Some(out_addr), Some(in_addr)) = (bulk_out, bulk_in) {
                        found = Some((ig.interface_number(), out_addr, in_addr, mps));
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
            found.ok_or_else(|| String::from("No MTP bulk IN/OUT endpoints found"))?
        };

        let intf = dev
            .claim_interface(intf_num)
            .map_err(|e| format!("Cannot claim USB interface {intf_num}: {e}"))?;

        let mut dir_handles = HashMap::new();
        dir_handles.insert(String::from("/"), ROOT_HANDLE);

        let mut client = Self {
            intf,
            ep_out,
            ep_in,
            max_packet,
            tid: 0,
            speed_label,
            dir_handles,
            dir_entries: HashMap::new(),
        };

        // Clear any leftover endpoint halts from an interrupted session before opening MTP
        let _ = client.intf.clear_halt(client.ep_in);
        let _ = client.intf.clear_halt(client.ep_out);

        client.cmd(0x1002, &[1])?;
        let (ct, code, _) = client.recv()?;
        if ct != 3 || (code != 0x2001 && code != 0x201E) {
            return Err(format!("MTP OpenSession failed: ct={ct} code={code:#06x}"));
        }
        Ok(client)
    }

    fn clear_if_stall(&self, endpoint: u8, err: TransferError) -> TransferError {
        if err == TransferError::Stall {
            let _ = self.intf.clear_halt(endpoint);
        }
        err
    }

    fn submit_out_chunk(
        &self,
        q: &mut nusb::transfer::Queue<Vec<u8>>,
        chunk: Vec<u8>,
    ) -> Result<(), String> {
        q.submit(chunk);
        let comp = block_on(q.next_complete());
        comp.status
            .map_err(|e| format!("USB bulk write failed: {}", self.clear_if_stall(self.ep_out, e)))
    }

    fn write_bulk(&self, data: &[u8]) -> Result<(), String> {
        let mut q = self.intf.bulk_out_queue(self.ep_out);
        let mut off = 0usize;
        while off < data.len() {
            let end = (off + 1_048_576).min(data.len());
            self.submit_out_chunk(&mut q, data[off..end].to_vec())?;
            off = end;
        }
        Ok(())
    }

    fn recv(&self) -> Result<(u16, u16, Vec<u8>), String> {
        let mut q = self.intf.bulk_in_queue(self.ep_in);
        q.submit(RequestBuffer::new(262_144));
        let comp = block_on(q.next_complete());
        comp.status
            .map_err(|e| format!("USB bulk read failed: {}", self.clear_if_stall(self.ep_in, e)))?;
        let first = comp.data;
        if first.len() < 12 {
            return Err(format!("Short MTP header: {} bytes", first.len()));
        }
        let total = u32::from_le_bytes([first[0], first[1], first[2], first[3]]) as usize;
        let ctype = u16::from_le_bytes([first[4], first[5]]);
        let code = u16::from_le_bytes([first[6], first[7]]);
        let mut full = Vec::with_capacity(total.min(8 * 1024 * 1024));
        full.extend_from_slice(&first);
        while full.len() < total {
            q.submit(RequestBuffer::new(262_144));
            let c2 = block_on(q.next_complete());
            c2.status
                .map_err(|e| format!("USB bulk read chunk failed: {}", self.clear_if_stall(self.ep_in, e)))?;
            if c2.data.is_empty() {
                break;
            }
            full.extend_from_slice(&c2.data);
        }
        let end = total.min(full.len());
        Ok((ctype, code, full[12..end].to_vec()))
    }

    /// Lightweight keepalive check (`OP_GetStorageIDs 0x1004`) confirming the Switch 2 MTP session is alive.
    pub fn ping(&mut self) -> bool {
        if self.cmd(0x1004, &[]).is_err() {
            return false;
        }
        matches!(self.recv(), Ok((2, _, _))) && matches!(self.recv(), Ok((3, 0x2001, _)))
    }

    fn cmd(&mut self, code: u16, params: &[u32]) -> Result<u32, String> {
        self.tid = self.tid.wrapping_add(1);
        let len = (12 + params.len() * 4) as u32;
        let mut pkt = Vec::with_capacity(len as usize);
        pkt.extend_from_slice(&len.to_le_bytes());
        pkt.extend_from_slice(&1u16.to_le_bytes());
        pkt.extend_from_slice(&code.to_le_bytes());
        pkt.extend_from_slice(&self.tid.to_le_bytes());
        for &p in params {
            pkt.extend_from_slice(&p.to_le_bytes());
        }
        self.write_bulk(&pkt)?;
        Ok(self.tid)
    }

    fn send_data(&self, code: u16, tid: u32, payload: &[u8]) -> Result<(), String> {
        let total = (12 + payload.len()) as u32;
        let mut pkt = Vec::with_capacity(12 + payload.len());
        pkt.extend_from_slice(&total.to_le_bytes());
        pkt.extend_from_slice(&2u16.to_le_bytes());
        pkt.extend_from_slice(&code.to_le_bytes());
        pkt.extend_from_slice(&tid.to_le_bytes());
        pkt.extend_from_slice(payload);
        self.write_bulk(&pkt)
    }

    fn build_obj_info(parent: u32, name: &str, fmt: u16, size32: u32) -> Vec<u8> {
        let mut buf = Vec::with_capacity(64 + name.len() * 2);
        buf.extend_from_slice(&STORAGE_ID.to_le_bytes()); // +0x00 storage
        buf.extend_from_slice(&fmt.to_le_bytes()); // +0x04 object format
        buf.extend_from_slice(&0u16.to_le_bytes()); // +0x06 protection status
        buf.extend_from_slice(&size32.to_le_bytes()); // +0x08 compressed size
        buf.extend_from_slice(&0u16.to_le_bytes()); // +0x0C thumb format
        for _ in 0..6 {
            // +0x0E..0x26 thumb size/w/h + img w/h/bitdepth (6 x u32 = 24B)
            buf.extend_from_slice(&0u32.to_le_bytes());
        }
        buf.extend_from_slice(&parent.to_le_bytes()); // +0x26 parent object
        let assoc: u16 = if fmt == 0x3001 { 1 } else { 0 };
        buf.extend_from_slice(&assoc.to_le_bytes()); // +0x2A association type
        buf.extend_from_slice(&0u32.to_le_bytes()); // +0x2C association desc
        buf.extend_from_slice(&0u32.to_le_bytes()); // +0x30 sequence number
        // +0x34 (offset 52): filename MTP string
        let utf16: Vec<u16> = name.encode_utf16().collect();
        buf.push((utf16.len() + 1) as u8);
        for cu in utf16 {
            buf.extend_from_slice(&cu.to_le_bytes());
        }
        buf.extend_from_slice(&0u16.to_le_bytes()); // null terminator
        buf.extend_from_slice(&[0u8; 3]); // captured, modified, keywords empty strings
        buf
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

    fn mtp_send_sizes(size: u64) -> (u32, u32) {
        if size <= u32::MAX as u64 - 13 {
            (size as u32, (12 + size) as u32)
        } else {
            (0xFFFF_FFFF, 0xFFFF_FFFF)
        }
    }

    fn mtp_needs_zlp(size: u64, max_packet: usize) -> bool {
        (12 + size) % max_packet.max(512) as u64 == 0
    }

    fn ls_handle(&mut self, parent: u32) -> Result<&HashMap<String, DirEntryInfo>, String> {
        if !self.dir_entries.contains_key(&parent) {
            self.cmd(0x1007, &[STORAGE_ID, 0, parent])?;
            let (ct, _, data) = self.recv()?;
            let mut map = HashMap::new();
            if ct == 2 {
                let (ct2, code2, _) = self.recv()?;
                if ct2 != 3 || code2 != 0x2001 {
                    return Err(format!("GetObjectHandles resp failed: ct={ct2} code={code2:#06x}"));
                }
                if data.len() >= 4 {
                    let count = u32::from_le_bytes([data[0], data[1], data[2], data[3]]) as usize;
                    for i in 0..count {
                        let off = 4 + i * 4;
                        if off + 4 > data.len() {
                            break;
                        }
                        let h = u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]);
                        self.cmd(0x1008, &[h])?;
                        let (ci, _, di) = self.recv()?;
                        let (cr, coder, _) = self.recv()?;
                        if ci != 2 || cr != 3 || coder != 0x2001 || di.len() < 53 {
                            continue;
                        }
                        let fmt = u16::from_le_bytes([di[4], di[5]]);
                        let sz = u32::from_le_bytes([di[8], di[9], di[10], di[11]]) as u64;
                        let fn_len = di[52] as usize;
                        let s_end = (53 + fn_len * 2).min(di.len());
                        let units: Vec<u16> = di[53..s_end]
                            .chunks_exact(2)
                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                            .take_while(|&u| u != 0)
                            .collect();
                        let name = String::from_utf16_lossy(&units);
                        map.insert(
                            name.clone(),
                            DirEntryInfo {
                                name,
                                is_dir: fmt == 0x3001,
                                size: sz,
                                handle: h,
                            },
                        );
                    }
                }
            }
            self.dir_entries.insert(parent, map);
        }
        Ok(self.dir_entries.get(&parent).expect("inserted"))
    }

    fn get_size64(&mut self, handle: u32) -> Result<u64, String> {
        self.cmd(0x9803, &[handle, 0xDC04])?;
        let (ct, _, data) = self.recv()?;
        let (ct_r, code_r, _) = self.recv()?;
        if ct != 2 || ct_r != 3 || code_r != 0x2001 || data.len() != 8 {
            return Err(format!("GetObjectPropValue size64 failed ({code_r:#06x})"));
        }
        Ok(u64::from_le_bytes(data[..8].try_into().unwrap()))
    }

    fn ensure_dir_handle(&mut self, sd_path: &str) -> Result<u32, String> {
        let norm = normalize_sd_path(sd_path);
        if let Some(&h) = self.dir_handles.get(&norm) {
            return Ok(h);
        }
        let mut cur_path = String::from("/");
        let mut cur_h = ROOT_HANDLE;
        for part in norm.split('/').filter(|s| !s.is_empty()) {
            cur_path = if cur_path == "/" {
                format!("/{part}")
            } else {
                format!("{cur_path}/{part}")
            };
            if let Some(&h) = self.dir_handles.get(&cur_path) {
                cur_h = h;
                continue;
            }
            let existing = self.ls_handle(cur_h)?.get(part).cloned();
            if let Some(info) = existing {
                if !info.is_dir {
                    return Err(format!("Expected directory at {cur_path}"));
                }
                cur_h = info.handle;
            } else {
                let tid = self.cmd(0x100C, &[STORAGE_ID, cur_h])?;
                let obj = Self::build_obj_info(cur_h, part, 0x3001, 0);
                self.send_data(0x100C, tid, &obj)?;
                let (ct, code, payload) = self.recv()?;
                if ct != 3 || code != 0x2001 || payload.len() < 12 {
                    return Err(format!("Create folder {cur_path} failed: {code:#06x}"));
                }
                let new_h = u32::from_le_bytes([payload[8], payload[9], payload[10], payload[11]]);
                if let Some(m) = self.dir_entries.get_mut(&cur_h) {
                    m.insert(
                        part.to_string(),
                        DirEntryInfo {
                            name: part.to_string(),
                            is_dir: true,
                            size: 0,
                            handle: new_h,
                        },
                    );
                }
                self.dir_entries.insert(new_h, HashMap::new());
                cur_h = new_h;
            }
            self.dir_handles.insert(cur_path.clone(), cur_h);
        }
        Ok(cur_h)
    }

    fn resolve_entry(&mut self, sd_path: &str) -> Result<Option<DirEntryInfo>, String> {
        let norm = normalize_sd_path(sd_path);
        if norm == "/" {
            return Ok(Some(DirEntryInfo {
                name: String::from("/"),
                is_dir: true,
                size: 0,
                handle: ROOT_HANDLE,
            }));
        }
        let mut cur_h = ROOT_HANDLE;
        let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
        for (idx, part) in parts.iter().enumerate() {
            let hit = self.ls_handle(cur_h)?.get(*part).cloned();
            let Some(info) = hit else {
                return Ok(None);
            };
            if idx + 1 == parts.len() {
                return Ok(Some(info));
            }
            if !info.is_dir {
                return Ok(None);
            }
            cur_h = info.handle;
        }
        Ok(None)
    }

    fn delete_handle(&mut self, parent_h: u32, name: &str, handle: u32) -> Result<(), String> {
        self.cmd(0x100B, &[handle, 0])?;
        let (ct, code, _) = self.recv()?;
        if ct != 3 || code != 0x2001 {
            return Err(format!("DeleteObject {name} failed: {code:#06x}"));
        }
        if let Some(m) = self.dir_entries.get_mut(&parent_h) {
            m.remove(name);
        }
        Ok(())
    }
}

impl Drop for UsbMtpBackend {
    fn drop(&mut self) {
        let _ = self.cmd(0x1003, &[]);
        let _ = self.recv();
    }
}

impl StorageBackend for UsbMtpBackend {
    fn device_label(&self) -> String {
        format!("Switch 2 ({} MTP)", self.speed_label)
    }

    fn is_usb(&self) -> bool {
        true
    }

    fn exists(&mut self, sd_path: &str) -> bool {
        matches!(self.resolve_entry(sd_path), Ok(Some(_)))
    }

    fn file_size(&mut self, sd_path: &str) -> Option<u64> {
        let info = self.resolve_entry(sd_path).ok().flatten()?;
        if info.is_dir {
            None
        } else {
            self.get_size64(info.handle).ok().or(Some(info.size))
        }
    }

    fn read_file(&mut self, sd_path: &str) -> Result<Vec<u8>, String> {
        let info = self
            .resolve_entry(sd_path)?
            .ok_or_else(|| format!("Not found on Switch 2: {sd_path}"))?;
        self.cmd(0x1009, &[info.handle])?;
        let (ct, _, data) = self.recv()?;
        let (ct2, code2, _) = self.recv()?;
        if ct != 2 || ct2 != 3 || code2 != 0x2001 {
            return Err(format!("GetObject {sd_path} failed: {code2:#06x}"));
        }
        Ok(data)
    }

    fn read_range(&mut self, sd_path: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        if len == 0 {
            return Ok(Vec::new());
        }
        let info = self
            .resolve_entry(sd_path)?
            .ok_or_else(|| format!("Not found on Switch 2: {sd_path}"))?;
        if info.size > 0 && info.size < u32::MAX as u64 && offset >= info.size {
            return Ok(Vec::new());
        }
        let off32 = u32::try_from(offset)
            .map_err(|_| format!("GetPartialObject offset overflow for {sd_path}"))?;
        let mut len32 = u32::try_from(len).unwrap_or(u32::MAX);
        if info.size > 0 && info.size < u32::MAX as u64 {
            let remaining = (info.size - offset).min(u32::MAX as u64) as u32;
            len32 = len32.min(remaining);
        }
        if len32 == 0 {
            return Ok(Vec::new());
        }
        self.cmd(0x101B, &[info.handle, off32, len32])?;
        let (ct, code, data) = self.recv()?;
        if ct == 3 {
            return Err(format!("GetPartialObject {sd_path} failed: {code:#06x}"));
        }
        let (ct2, code2, _) = self.recv()?;
        if ct != 2 || ct2 != 3 || code2 != 0x2001 {
            return Err(format!("GetPartialObject {sd_path} failed: {code2:#06x}"));
        }
        Ok(data)
    }

    fn mkdir_all(&mut self, sd_path: &str) -> Result<(), String> {
        self.ensure_dir_handle(sd_path).map(|_| ())
    }

    fn list_dir(&mut self, sd_path: &str) -> Result<Vec<DirEntryInfo>, String> {
        let info = self
            .resolve_entry(sd_path)?
            .ok_or_else(|| format!("Directory missing: {sd_path}"))?;
        Ok(self.ls_handle(info.handle)?.values().cloned().collect())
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
        let norm = normalize_sd_path(sd_path);
        let (parent_dir, name) = norm
            .rsplit_once('/')
            .map(|(d, f)| (if d.is_empty() { "/" } else { d }, f))
            .ok_or_else(|| format!("Invalid SD path: {sd_path}"))?;
        let parent_h = self.ensure_dir_handle(parent_dir)?;

        if let Some(existing) = self.ls_handle(parent_h)?.get(name).cloned() {
            self.delete_handle(parent_h, name, existing.handle)?;
        }

        let (obj_size32, hdr_len) = Self::mtp_send_sizes(size);
        let tid = self.cmd(0x100C, &[STORAGE_ID, parent_h])?;
        let obj = Self::build_obj_info(parent_h, name, 0x3000, obj_size32);
        self.send_data(0x100C, tid, &obj)?;
        let (ct, code, _) = self.recv()?;
        if ct != 3 || code != 0x2001 {
            return Err(format!("SendObjectInfo {norm} failed: {code:#06x}"));
        }

        let tid2 = self.cmd(0x100D, &[])?;
        let mut sent = 0u64;
        let chunk_sz = 1_048_576usize;
        let mut buf = vec![0u8; chunk_sz];

        // Pack 12-byte MTP Data header together with first file chunk
        buf[0..4].copy_from_slice(&hdr_len.to_le_bytes());
        buf[4..6].copy_from_slice(&2u16.to_le_bytes());
        buf[6..8].copy_from_slice(&0x100Du16.to_le_bytes());
        buf[8..12].copy_from_slice(&tid2.to_le_bytes());

        let first_read = Self::read_full_or_eof(reader, &mut buf[12..])?;
        let mut out_q = self.intf.bulk_out_queue(self.ep_out);
        self.submit_out_chunk(&mut out_q, buf[..12 + first_read].to_vec())?;
        sent += first_read as u64;
        on_progress(sent, size);

        while sent < size {
            let n = Self::read_full_or_eof(reader, &mut buf)?;
            if n == 0 {
                break;
            }
            self.submit_out_chunk(&mut out_q, buf[..n].to_vec())?;
            sent += n as u64;
            on_progress(sent, size);
        }

        if sent != size {
            return Err(format!("Short read during MTP upload: {sent} != {size}"));
        }

        if Self::mtp_needs_zlp(size, self.max_packet) {
            let _ = self.submit_out_chunk(&mut out_q, Vec::new());
        }
        drop(out_q);

        let (ct2, code2, _) = self.recv()?;
        if ct2 != 3 || code2 != 0x2001 {
            return Err(format!("SendObject {norm} failed: {code2:#06x}"));
        }

        // Refresh directory cache entry cleanly
        self.dir_entries.remove(&parent_h);
        Ok(())
    }
}

#[allow(dead_code)]
fn _assert_seekable<T: Seek>(_: &mut T, _: SeekFrom) {}

#[cfg(test)]
mod tests {
    use super::UsbMtpBackend;

    #[test]
    fn build_obj_info_matches_mtp_52_byte_header_layout() {
        let name = "kanso.nro";
        let buf = UsbMtpBackend::build_obj_info(7, name, 0x3000, 1234);
        // Header before filename string is 52 bytes per MTP 1.1 ObjectInfo dataset
        assert_eq!(buf[52], (name.len() + 1) as u8);
        let parent = u32::from_le_bytes(buf[38..42].try_into().unwrap());
        let assoc = u16::from_le_bytes(buf[42..44].try_into().unwrap());
        assert_eq!(parent, 7);
        assert_eq!(assoc, 0);
        let decoded: Vec<u16> = buf[53..53 + name.len() * 2]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        assert_eq!(String::from_utf16(&decoded).unwrap(), name);
    }

    #[test]
    fn mtp_send_sizes_handles_4gib_boundary_without_overflow() {
        assert_eq!(UsbMtpBackend::mtp_send_sizes(1234), (1234, 1246));
        assert_eq!(
            UsbMtpBackend::mtp_send_sizes(u32::MAX as u64 - 13),
            (u32::MAX - 13, u32::MAX - 1)
        );
        assert_eq!(
            UsbMtpBackend::mtp_send_sizes(u32::MAX as u64 - 12),
            (0xFFFF_FFFF, 0xFFFF_FFFF)
        );
        assert_eq!(
            UsbMtpBackend::mtp_send_sizes(18 * 1024 * 1024 * 1024u64),
            (0xFFFF_FFFF, 0xFFFF_FFFF)
        );
    }

    #[test]
    fn mtp_needs_zlp_uses_actual_endpoint_max_packet_size() {
        // 500 + 12 = 512: needs ZLP on USB 2.0 (512B), NOT on USB 3.0 (1024B)
        assert!(UsbMtpBackend::mtp_needs_zlp(500, 512));
        assert!(!UsbMtpBackend::mtp_needs_zlp(500, 1024));
        // 1012 + 12 = 1024: needs ZLP on both
        assert!(UsbMtpBackend::mtp_needs_zlp(1012, 1024));
    }

    #[test]
    fn read_full_or_eof_coalesces_short_reads() {
        struct ShortReader<'a>(&'a [u8], usize);
        impl<'a> std::io::Read for ShortReader<'a> {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                if self.1 >= self.0.len() {
                    return Ok(0);
                }
                let take = 3.min(out.len()).min(self.0.len() - self.1);
                out[..take].copy_from_slice(&self.0[self.1..self.1 + take]);
                self.1 += take;
                Ok(take)
            }
        }
        let mut r = ShortReader(b"abcdefghij", 0);
        let mut buf = [0u8; 8];
        let n1 = UsbMtpBackend::read_full_or_eof(&mut r, &mut buf).unwrap();
        assert_eq!(n1, 8);
        assert_eq!(&buf, b"abcdefgh");
        let n2 = UsbMtpBackend::read_full_or_eof(&mut r, &mut buf).unwrap();
        assert_eq!(n2, 2);
        assert_eq!(&buf[..n2], b"ij");
    }
}
