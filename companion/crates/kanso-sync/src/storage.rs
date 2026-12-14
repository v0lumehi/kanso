use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use futures_lite::future::block_on;
use nusb::Interface;
use nusb::transfer::{RequestBuffer, TransferError};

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
    let parts: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
    if parts.is_empty() { String::from("/") } else { format!("/{}", parts.join("/")) }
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
        if rel.is_empty() { self.root.clone() } else { self.root.join(rel) }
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
        std::fs::metadata(self.resolve_fs(sd_path)).ok().map(|m| m.len())
    }

    fn read_file(&mut self, sd_path: &str) -> Result<Vec<u8>, String> {
        let p = self.resolve_fs(sd_path);
        std::fs::read(&p).map_err(|e| format!("Read {}: {e}", p.display()))
    }

    fn read_range(&mut self, sd_path: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        use std::io::{Read, Seek, SeekFrom};
        let p = self.resolve_fs(sd_path);
        let mut f = std::fs::File::open(&p).map_err(|e| format!("Read {}: {e}", p.display()))?;
        f.seek(SeekFrom::Start(offset)).map_err(|e| format!("Seek {}: {e}", p.display()))?;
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
            out.push(DirEntryInfo { name, is_dir: meta.is_dir(), size: meta.len(), handle: 0 });
        }
        Ok(out)
    }

    fn write_file_bytes(&mut self, sd_path: &str, data: &[u8]) -> Result<(), String> {
        let p = self.resolve_fs(sd_path);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("Mkdir {}: {e}", parent.display()))?;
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
            std::fs::create_dir_all(parent).map_err(|e| format!("Mkdir {}: {e}", parent.display()))?;
        }
        let mut out = std::fs::File::create(&p).map_err(|e| format!("Create {}: {e}", p.display()))?;
        let mut buf = vec![0u8; 512 * 1024];
        let mut written = 0u64;
        loop {
            let n = reader.read(&mut buf).map_err(|e| format!("Read source: {e}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| format!("Write {}: {e}", p.display()))?;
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
    ["kaihen", "switch", "games", "Nintendo", "atmosphere"].iter().any(|d| path.join(d).is_dir())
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

/// Re-enumerates the Switch 2 on the USB bus and waits until it is back. A bus reset puts both
/// ends of every endpoint back to their initial state, which recovers a pipe whose sequence
/// state the two ends no longer agree on (the session then hangs without any error).
pub fn usb_reenumerate_switch() -> Result<(), String> {
    let info = nusb::list_devices()
        .map_err(|e| format!("USB enumeration failed: {e}"))?
        .find(|d| d.vendor_id() == SWITCH_MTP_VID && d.product_id() == SWITCH_MTP_PID)
        .ok_or_else(|| String::from("Switch 2 USB MTP device (057e:201d) not connected"))?;
    let dev = info.open().map_err(|e| format!("Cannot open Switch 2 USB device: {e}"))?;
    dev.reset().map_err(|e| format!("USB reset of the Switch 2 failed: {e}"))?;
    drop(dev);
    let deadline = Instant::now() + Duration::from_secs(15);
    std::thread::sleep(Duration::from_millis(500));
    while Instant::now() < deadline {
        if is_usb_mtp_available() {
            // The device is listed before its MTP responder has re-posted its first read.
            std::thread::sleep(Duration::from_millis(500));
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(String::from("Switch 2 did not come back after the USB reset"))
}

/// How long one USB transfer (one chunk of at most 1 MiB, or the wait for an answer) may take
/// before the Switch 2 counts as hung. The limit is per chunk, not per file: a large transfer
/// keeps making progress and never comes near it. It is long because the answer to the last
/// chunk of an upload comes only after the Switch 2 has flushed the file to the SD card.
const USB_IDLE_LIMIT: Duration = Duration::from_secs(120);

/// The deadlines that wait now; one helper thread wakes each task when its time is up.
#[derive(Default)]
struct TimerTable {
    next_id: u64,
    entries: HashMap<u64, (Instant, std::task::Waker)>,
}

type Timers = (std::sync::Mutex<TimerTable>, std::sync::Condvar);

fn timers() -> &'static Timers {
    static TIMERS: std::sync::OnceLock<Timers> = std::sync::OnceLock::new();
    TIMERS.get_or_init(|| {
        // The thread waits in `timers()` until this init is done.
        let _ = std::thread::Builder::new().name(String::from("kanso-usb-timer")).spawn(timer_loop);
        Default::default()
    })
}

fn timer_loop() {
    let (lock, cv) = timers();
    let mut t = lock.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let now = Instant::now();
        t.entries.retain(|_, (at, waker)| {
            if *at <= now {
                waker.wake_by_ref();
                false
            } else {
                true
            }
        });
        let next = t.entries.values().map(|(at, _)| *at).min();
        t = match next {
            Some(at) => cv.wait_timeout(t, at.saturating_duration_since(now)).unwrap_or_else(|e| e.into_inner()).0,
            None => cv.wait(t).unwrap_or_else(|e| e.into_inner()),
        };
    }
}

/// A future that is ready at `at`. One shared helper thread wakes the task then, and a deadline
/// that is dropped before its time is removed again, so a wait per USB chunk costs no thread.
struct Deadline {
    at: Instant,
    id: Option<u64>,
}

impl Deadline {
    fn new(at: Instant) -> Self {
        Self { at, id: None }
    }
}

impl Drop for Deadline {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let mut t = timers().0.lock().unwrap_or_else(|e| e.into_inner());
            t.entries.remove(&id);
        }
    }
}

impl std::future::Future for Deadline {
    type Output = ();
    fn poll(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<()> {
        if Instant::now() >= self.at {
            return std::task::Poll::Ready(());
        }
        let (lock, cv) = timers();
        let mut t = lock.lock().unwrap_or_else(|e| e.into_inner());
        let id = match self.id {
            Some(id) => id,
            None => {
                t.next_id += 1;
                t.next_id
            }
        };
        t.entries.insert(id, (self.at, cx.waker().clone()));
        drop(t);
        self.id = Some(id);
        cv.notify_one();
        std::task::Poll::Pending
    }
}

/// How long a cancelled transfer may take to come back. A transfer that does not come back in
/// this time is left to the queue, which cancels it again and frees it when it is dropped.
const USB_CANCEL_LIMIT: Duration = Duration::from_secs(5);

/// Waits for the next completion of the queue `$q` for at most `$limit`; on timeout the queue is
/// cancelled and drained so no transfer stays in flight. (A macro: nusb keeps the request trait private.)
macro_rules! next_complete_within {
    ($q:expr, $limit:expr) => {{
        let q = &mut $q;
        let done = block_on(futures_lite::future::or(async { Some(q.next_complete().await) }, async {
            Deadline::new(Instant::now() + $limit).await;
            None
        }));
        if done.is_none() {
            q.cancel_all();
            // The drain has its own limit: a cancel that the system does not complete must not
            // turn the timeout into a wait without end.
            let drain_until = Instant::now() + USB_CANCEL_LIMIT;
            while q.pending() > 0 {
                let drained = block_on(futures_lite::future::or(
                    async {
                        let _ = q.next_complete().await;
                        true
                    },
                    async {
                        Deadline::new(drain_until).await;
                        false
                    },
                ));
                if !drained {
                    break;
                }
            }
        }
        done
    }};
}

fn is_nusb_mtp_available() -> bool {
    nusb::list_devices()
        .map(|devs| devs.into_iter().any(|d| d.vendor_id() == SWITCH_MTP_VID && d.product_id() == SWITCH_MTP_PID))
        .unwrap_or(false)
}

pub fn is_usb_mtp_available() -> bool {
    #[cfg(target_os = "windows")]
    if crate::storage_wpd::is_wpd_switch_available() {
        return true;
    }
    is_nusb_mtp_available()
}

pub struct UsbMtpBackend {
    inner: UsbMtpInner,
}

enum UsbMtpInner {
    Nusb(NusbMtpBackend),
    #[cfg(target_os = "windows")]
    Wpd(crate::storage_wpd::WpdMtpBackend),
}

impl UsbMtpBackend {
    pub fn open() -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        {
            match crate::storage_wpd::WpdMtpBackend::open() {
                Ok(wpd) => return Ok(Self { inner: UsbMtpInner::Wpd(wpd) }),
                Err(wpd_err) => {
                    if is_nusb_mtp_available() {
                        return NusbMtpBackend::open()
                            .map(|nusb| Self { inner: UsbMtpInner::Nusb(nusb) })
                            .map_err(|nusb_err| format!("{wpd_err}; WinUSB fallback failed: {nusb_err}"));
                    }
                    return Err(wpd_err);
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        NusbMtpBackend::open().map(|nusb| Self { inner: UsbMtpInner::Nusb(nusb) })
    }

    pub fn open_without_reset() -> Result<Self, String> {
        #[cfg(target_os = "windows")]
        {
            if let Ok(wpd) = crate::storage_wpd::WpdMtpBackend::open() {
                return Ok(Self { inner: UsbMtpInner::Wpd(wpd) });
            }
        }
        NusbMtpBackend::open_without_reset().map(|nusb| Self { inner: UsbMtpInner::Nusb(nusb) })
    }

    pub fn ping(&mut self) -> bool {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.ping(),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.ping(),
        }
    }

    pub fn storage_info(&mut self) -> Result<(u64, u64), String> {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.storage_info(),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(_) => Err(String::from("GetStorageInfo is not implemented on Windows WPD")),
        }
    }

    pub fn remove_file(&mut self, sd_path: &str) -> Result<bool, String> {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.remove_file(sd_path),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.remove_file(sd_path),
        }
    }

    pub fn remove_dir_all(&mut self, sd_path: &str) -> Result<bool, String> {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.remove_dir_all(sd_path),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.remove_dir_all(sd_path),
        }
    }
}

impl StorageBackend for UsbMtpBackend {
    fn device_label(&self) -> String {
        match &self.inner {
            UsbMtpInner::Nusb(b) => b.device_label(),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.device_label(),
        }
    }

    fn is_usb(&self) -> bool {
        true
    }

    fn exists(&mut self, sd_path: &str) -> bool {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.exists(sd_path),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.exists(sd_path),
        }
    }

    fn file_size(&mut self, sd_path: &str) -> Option<u64> {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.file_size(sd_path),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.file_size(sd_path),
        }
    }

    fn read_file(&mut self, sd_path: &str) -> Result<Vec<u8>, String> {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.read_file(sd_path),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.read_file(sd_path),
        }
    }

    fn read_range(&mut self, sd_path: &str, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.read_range(sd_path, offset, len),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.read_range(sd_path, offset, len),
        }
    }

    fn mkdir_all(&mut self, sd_path: &str) -> Result<(), String> {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.mkdir_all(sd_path),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.mkdir_all(sd_path),
        }
    }

    fn list_dir(&mut self, sd_path: &str) -> Result<Vec<DirEntryInfo>, String> {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.list_dir(sd_path),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.list_dir(sd_path),
        }
    }

    fn write_file_bytes(&mut self, sd_path: &str, data: &[u8]) -> Result<(), String> {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.write_file_bytes(sd_path, data),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.write_file_bytes(sd_path, data),
        }
    }

    fn write_file_from_reader(
        &mut self,
        sd_path: &str,
        size: u64,
        reader: &mut dyn Read,
        on_progress: &mut dyn FnMut(u64, u64),
    ) -> Result<(), String> {
        match &mut self.inner {
            UsbMtpInner::Nusb(b) => b.write_file_from_reader(sd_path, size, reader, on_progress),
            #[cfg(target_os = "windows")]
            UsbMtpInner::Wpd(b) => b.write_file_from_reader(sd_path, size, reader, on_progress),
        }
    }
}

struct NusbMtpBackend {
    intf: Interface,
    ep_out: u8,
    ep_in: u8,
    max_packet: usize,
    tid: u32,
    speed_label: String,
    dir_handles: HashMap<String, u32>,
    dir_entries: HashMap<u32, HashMap<String, DirEntryInfo>>,
    /// True while the session is open and in step with the Switch 2. It is false before
    /// `OpenSession` has answered and after a transfer timed out: the cancelled transfer may have
    /// lost data, so the next answer on the pipe could belong to the old request. Then no further
    /// command is sent (also no `CloseSession` in `Drop`) and the caller must open a new session.
    session_ok: std::sync::atomic::AtomicBool,
}

impl NusbMtpBackend {
    pub fn open() -> Result<Self, String> {
        match Self::open_once() {
            Ok(client) => Ok(client),
            Err(first) => {
                // A session that does not answer is recovered with a bus reset, once.
                usb_reenumerate_switch().map_err(|e| format!("{first}; recovery failed: {e}"))?;
                Self::open_once().map_err(|e| format!("{e} (also after a USB reset)"))
            }
        }
    }

    /// Like `open`, but without the USB reset when the first try fails. For polling: a device that
    /// is listed on the bus but does not serve MTP yet must not be reset again and again.
    pub fn open_without_reset() -> Result<Self, String> {
        Self::open_once()
    }

    fn open_once() -> Result<Self, String> {
        let info = nusb::list_devices()
            .map_err(|e| format!("USB enumeration failed: {e}"))?
            .find(|d| d.vendor_id() == SWITCH_MTP_VID && d.product_id() == SWITCH_MTP_PID)
            .ok_or_else(|| String::from("Switch 2 USB MTP device (057e:201d) not connected"))?;

        let speed_label = match info.speed() {
            Some(nusb::Speed::Super) | Some(nusb::Speed::SuperPlus) => String::from("USB 3.0"),
            _ => String::from("USB 2.0"),
        };

        let dev = info.open().map_err(|e| format!("Cannot open Switch 2 USB device: {e}"))?;

        let (intf_num, ep_out, ep_in, max_packet) = {
            let cfg = dev.active_configuration().map_err(|e| format!("No active USB configuration: {e}"))?;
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

        let intf = dev.claim_interface(intf_num).map_err(|e| format!("Cannot claim USB interface {intf_num}: {e}"))?;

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
            session_ok: std::sync::atomic::AtomicBool::new(false),
        };

        // Clear any leftover endpoint halts from an interrupted session before opening MTP
        // No unconditional CLEAR_FEATURE(ENDPOINT_HALT) here: on an endpoint that is not halted the
        // Switch keeps its sequence state while the Mac resets its own, and the next session hangs.
        // A real stall is cleared where it is reported (`clear_if_stall`).
        client.open_session()?;
        Ok(client)
    }

    /// `OpenSession(1)` with a bounded wait, so a pipe that does not answer is an error, not a hang.
    fn open_session(&mut self) -> Result<(), String> {
        const LIMIT: Duration = Duration::from_secs(3);
        self.tid = self.tid.wrapping_add(1);
        let mut pkt = Vec::with_capacity(16);
        pkt.extend_from_slice(&16u32.to_le_bytes());
        pkt.extend_from_slice(&1u16.to_le_bytes());
        pkt.extend_from_slice(&0x1002u16.to_le_bytes());
        pkt.extend_from_slice(&self.tid.to_le_bytes());
        pkt.extend_from_slice(&1u32.to_le_bytes());
        let mut out = self.intf.bulk_out_queue(self.ep_out);
        out.submit(pkt);
        let sent =
            next_complete_within!(out, LIMIT).ok_or("MTP OpenSession: the Switch 2 did not accept the command")?;
        sent.status.map_err(|e| format!("MTP OpenSession write failed: {}", self.clear_if_stall(self.ep_out, e)))?;
        let mut inq = self.intf.bulk_in_queue(self.ep_in);
        inq.submit(RequestBuffer::new(512));
        let got = next_complete_within!(inq, LIMIT).ok_or("MTP OpenSession: the Switch 2 did not answer")?;
        got.status.map_err(|e| format!("MTP OpenSession read failed: {}", self.clear_if_stall(self.ep_in, e)))?;
        let d = got.data;
        let ct = d.get(4..6).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        let code = d.get(6..8).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        if ct != 3 || (code != 0x2001 && code != 0x201E) {
            return Err(format!("MTP OpenSession failed: ct={ct} code={code:#06x}"));
        }
        self.session_ok.store(true, std::sync::atomic::Ordering::Relaxed);
        Ok(())
    }

    /// Marks the session as out of step after a transfer that timed out.
    fn session_lost(&self) {
        self.session_ok.store(false, std::sync::atomic::Ordering::Relaxed);
    }

    fn clear_if_stall(&self, endpoint: u8, err: TransferError) -> TransferError {
        if err == TransferError::Stall {
            let _ = self.intf.clear_halt(endpoint);
        }
        err
    }

    fn submit_out_chunk(&self, q: &mut nusb::transfer::Queue<Vec<u8>>, chunk: Vec<u8>) -> Result<(), String> {
        q.submit(chunk);
        let comp = next_complete_within!(*q, USB_IDLE_LIMIT).ok_or_else(|| {
            self.session_lost();
            format!("USB bulk write: the Switch 2 took no data for {} s", USB_IDLE_LIMIT.as_secs())
        })?;
        comp.status.map_err(|e| format!("USB bulk write failed: {}", self.clear_if_stall(self.ep_out, e)))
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
        let no_answer = || {
            self.session_lost();
            format!("USB bulk read: no answer from the Switch 2 for {} s", USB_IDLE_LIMIT.as_secs())
        };
        let comp = next_complete_within!(q, USB_IDLE_LIMIT).ok_or_else(no_answer)?;
        comp.status.map_err(|e| format!("USB bulk read failed: {}", self.clear_if_stall(self.ep_in, e)))?;
        let first = comp.data;
        if first.len() < 12 {
            return Err(format!("Short MTP header: {} bytes", first.len()));
        }
        let total = u32::from_le_bytes([first[0], first[1], first[2], first[3]]) as usize;
        if total < 12 {
            return Err(format!("Bad MTP container length: {total}"));
        }
        let ctype = u16::from_le_bytes([first[4], first[5]]);
        let code = u16::from_le_bytes([first[6], first[7]]);
        let mut full = Vec::with_capacity(total.min(8 * 1024 * 1024));
        full.extend_from_slice(&first);
        while full.len() < total {
            q.submit(RequestBuffer::new(262_144));
            let c2 = next_complete_within!(q, USB_IDLE_LIMIT).ok_or_else(no_answer)?;
            c2.status.map_err(|e| format!("USB bulk read chunk failed: {}", self.clear_if_stall(self.ep_in, e)))?;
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

    /// Query `(max_capacity, free_space_bytes)` via MTP `GetStorageInfo` (`0x1005`).
    pub fn storage_info(&mut self) -> Result<(u64, u64), String> {
        self.cmd(0x1005, &[STORAGE_ID])?;
        let (ct, code, data) = self.recv()?;
        if ct == 3 {
            return Err(format!("GetStorageInfo failed ({code:#06x})"));
        }
        let (ct_r, code_r, _) = self.recv()?;
        if ct != 2 || ct_r != 3 || code_r != 0x2001 || data.len() < 22 {
            return Err(format!("GetStorageInfo failed ({code_r:#06x})"));
        }
        let max_capacity = u64::from_le_bytes(data[6..14].try_into().unwrap());
        let free_space_bytes = u64::from_le_bytes(data[14..22].try_into().unwrap());
        Ok((max_capacity, free_space_bytes))
    }

    fn cmd(&mut self, code: u16, params: &[u32]) -> Result<u32, String> {
        if !self.session_ok.load(std::sync::atomic::Ordering::Relaxed) {
            return Err(String::from(
                "the MTP session is not usable after a USB timeout; connect to the Switch 2 again",
            ));
        }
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
        if size <= u32::MAX as u64 - 13 { (size as u32, (12 + size) as u32) } else { (0xFFFF_FFFF, 0xFFFF_FFFF) }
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
                        if ci == 3 {
                            continue;
                        }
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
                        map.insert(name.clone(), DirEntryInfo { name, is_dir: fmt == 0x3001, size: sz, handle: h });
                    }
                }
            }
            self.dir_entries.insert(parent, map);
        }
        Ok(self.dir_entries.get(&parent).expect("inserted"))
    }

    fn get_size64(&mut self, handle: u32) -> Result<u64, String> {
        self.cmd(0x9803, &[handle, 0xDC04])?;
        let (ct, code, data) = self.recv()?;
        if ct == 3 {
            return Err(format!("GetObjectPropValue size64 failed ({code:#06x})"));
        }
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
            cur_path = if cur_path == "/" { format!("/{part}") } else { format!("{cur_path}/{part}") };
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
                        DirEntryInfo { name: part.to_string(), is_dir: true, size: 0, handle: new_h },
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
            return Ok(Some(DirEntryInfo { name: String::from("/"), is_dir: true, size: 0, handle: ROOT_HANDLE }));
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

    /// Deletes one file on the SD card; a missing file is not an error.
    pub fn remove_file(&mut self, sd_path: &str) -> Result<bool, String> {
        let norm = normalize_sd_path(sd_path);
        let (parent_dir, name) = norm
            .rsplit_once('/')
            .map(|(d, f)| (if d.is_empty() { "/" } else { d }, f))
            .ok_or_else(|| format!("Invalid SD path: {sd_path}"))?;
        let Some(parent) = self.resolve_entry(parent_dir)? else {
            return Ok(false);
        };
        let Some(entry) = self.ls_handle(parent.handle)?.get(name).cloned() else {
            return Ok(false);
        };
        if entry.is_dir {
            return Err(format!("{sd_path} is a directory"));
        }
        self.delete_handle(parent.handle, name, entry.handle)?;
        Ok(true)
    }

    /// Deletes one folder on the SD card with all that is in it (the device deletes the tree); a missing
    /// folder is not an error. A file at that path is an error: [`Self::remove_file`] is for files.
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
        let Some(entry) = self.ls_handle(parent.handle)?.get(name).cloned() else {
            return Ok(false);
        };
        if !entry.is_dir {
            return Err(format!("{sd_path} is a file"));
        }
        self.delete_handle(parent.handle, name, entry.handle)?;
        self.dir_entries.remove(&entry.handle);
        Ok(true)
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

impl Drop for NusbMtpBackend {
    fn drop(&mut self) {
        // `cmd` sends nothing when the session never opened or a transfer timed out: a
        // `CloseSession` there would only wait for the idle limit again, twice.
        if self.cmd(0x1003, &[]).is_ok() {
            let _ = self.recv();
        }
    }
}

impl StorageBackend for NusbMtpBackend {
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
        if info.is_dir { None } else { self.get_size64(info.handle).ok().or(Some(info.size)) }
    }

    fn read_file(&mut self, sd_path: &str) -> Result<Vec<u8>, String> {
        let info = self.resolve_entry(sd_path)?.ok_or_else(|| format!("Not found on Switch 2: {sd_path}"))?;
        self.cmd(0x1009, &[info.handle])?;
        let (ct, code, data) = self.recv()?;
        if ct == 3 {
            return Err(format!("GetObject {sd_path} failed: {code:#06x}"));
        }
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
        let info = self.resolve_entry(sd_path)?.ok_or_else(|| format!("Not found on Switch 2: {sd_path}"))?;
        if info.size > 0 && info.size < u32::MAX as u64 && offset >= info.size {
            return Ok(Vec::new());
        }
        let mut len32 = u32::try_from(len).unwrap_or(u32::MAX);
        if info.size > 0 && info.size < u32::MAX as u64 {
            let remaining = (info.size - offset).min(u32::MAX as u64) as u32;
            len32 = len32.min(remaining);
        }
        if len32 == 0 {
            return Ok(Vec::new());
        }
        // Past 4 GiB the 32-bit GetPartialObject cannot address the data; Kanso's server answers the Android
        // 64-bit variant (handle, offset low, offset high, length).
        match u32::try_from(offset) {
            Ok(off32) => self.cmd(0x101B, &[info.handle, off32, len32])?,
            Err(_) => self.cmd(0x95C1, &[info.handle, offset as u32, (offset >> 32) as u32, len32])?,
        };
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
        let info = self.resolve_entry(sd_path)?.ok_or_else(|| format!("Directory missing: {sd_path}"))?;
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
    use super::NusbMtpBackend as UsbMtpBackend;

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
        let decoded: Vec<u16> =
            buf[53..53 + name.len() * 2].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        assert_eq!(String::from_utf16(&decoded).unwrap(), name);
    }

    #[test]
    fn mtp_send_sizes_handles_4gib_boundary_without_overflow() {
        assert_eq!(UsbMtpBackend::mtp_send_sizes(1234), (1234, 1246));
        assert_eq!(UsbMtpBackend::mtp_send_sizes(u32::MAX as u64 - 13), (u32::MAX - 13, u32::MAX - 1));
        assert_eq!(UsbMtpBackend::mtp_send_sizes(u32::MAX as u64 - 12), (0xFFFF_FFFF, 0xFFFF_FFFF));
        assert_eq!(UsbMtpBackend::mtp_send_sizes(18 * 1024 * 1024 * 1024u64), (0xFFFF_FFFF, 0xFFFF_FFFF));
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
    fn deadline_wakes_a_waiting_task_and_a_dropped_one_leaves_no_entry() {
        use super::{Deadline, timers};
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let got = futures_lite::future::block_on(futures_lite::future::or(
            async {
                std::future::pending::<()>().await;
                1
            },
            async {
                Deadline::new(Instant::now() + Duration::from_millis(50)).await;
                2
            },
        ));
        assert_eq!(got, 2);
        assert!(t0.elapsed() >= Duration::from_millis(50));
        // A deadline that loses the race is removed from the table.
        for _ in 0..100 {
            let got = futures_lite::future::block_on(futures_lite::future::or(
                async {
                    futures_lite::future::yield_now().await;
                    1
                },
                async {
                    Deadline::new(Instant::now() + Duration::from_secs(60)).await;
                    2
                },
            ));
            assert_eq!(got, 1);
        }
        let table = timers().0.lock().unwrap();
        let far = Instant::now() + Duration::from_secs(30);
        assert_eq!(table.entries.values().filter(|(at, _)| *at > far).count(), 0);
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
