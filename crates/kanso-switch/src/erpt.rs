//! Copies the console's new error reports to `sdmc:/kanso/reports/` (see `kanso_core::erpt`): one file per report,
//! named by its time and id, and a line per report in `reports.txt` with its error code. Faults of Switch 2 games
//! never reach the loader; their reports are the only record of where a game was when the console closed it.
//!
//! Talks to the service `erpt:r` with plain CMIF messages: command 1 gives its manager, whose command 0 fills the
//! list; command 0 gives a report object, whose command 0 opens a report by id, 1 reads it and 4 closes it.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use kanso_core::erpt::{describe, error_code, file_name, id_hex, parse_list, LIST_SIZE};

use crate::ffi::{arm_get_tls, r_failed, svcCloseHandle, svcSendSyncRequest, Handle};
use crate::fs::{sd_create_dir_all, sd_exists, sd_read_file, sd_write_file};

const DIR: &str = "/kanso/reports";
const INDEX: &str = "/kanso/reports/reports.txt";
/// Bytes of one report copied at most.
const MAX_REPORT: usize = 1 << 20;
const READ_CHUNK: usize = 0x10000;

extern "C" {
    fn smGetServiceOriginal(handle_out: *mut Handle, name: u64) -> u32;
}

struct Reply {
    result: u32,
    moved: Option<Handle>,
    data: [u8; 16],
}

/// Sends CMIF request `cmd` with `input` and, when given, one output buffer (type B, mapped alias).
unsafe fn request(h: Handle, cmd: u32, input: &[u8], out_buf: Option<&mut [u8]>) -> Option<Reply> {
    let tls = arm_get_tls();
    core::ptr::write_bytes(tls, 0, 0x100);
    let w32 = |off: usize, v: u32| core::ptr::write_unaligned(tls.add(off) as *mut u32, v);
    let nb = u32::from(out_buf.is_some());
    let words = (16 + 16 + input.len() + 3) / 4;
    w32(0, 4 | (nb << 24));
    w32(4, words as u32);
    let mut off = 8;
    if let Some(buf) = out_buf {
        let addr = buf.as_mut_ptr() as u64;
        let size = buf.len() as u64;
        w32(off, size as u32);
        w32(off + 4, addr as u32);
        let hi = (((addr >> 36) as u32) & 0x3F_FFFF) << 2
            | ((size >> 32) as u32 & 0xF) << 24
            | ((addr >> 32) as u32 & 0xF) << 28;
        w32(off + 8, hi);
        off += 12;
    }
    let data = (off + 15) & !15;
    w32(data, 0x4943_4653); // SFCI
    w32(data + 8, cmd);
    core::ptr::copy_nonoverlapping(input.as_ptr(), tls.add(data + 16), input.len());
    if r_failed(svcSendSyncRequest(h)) {
        return None;
    }
    let r32 = |off: usize| core::ptr::read_unaligned(tls.add(off) as *const u32);
    let (w0, w1) = (r32(0), r32(4));
    let mut off = 8;
    let mut moved = None;
    if w1 >> 31 != 0 {
        let sh = r32(8);
        off = 12;
        if sh & 1 != 0 {
            off += 8;
        }
        let copies = ((sh >> 1) & 0xF) as usize;
        let moves = ((sh >> 5) & 0xF) as usize;
        off += 4 * copies;
        if moves > 0 {
            moved = Some(r32(off));
        }
        off += 4 * moves;
    }
    off +=
        8 * ((w0 >> 16) & 0xF) as usize + 12 * (((w0 >> 20) & 0xF) + ((w0 >> 24) & 0xF) + ((w0 >> 28) & 0xF)) as usize;
    let data = (off + 15) & !15;
    if r32(data) != 0x4F43_4653 {
        return None; // not SFCO
    }
    let mut out = [0u8; 16];
    core::ptr::copy_nonoverlapping(tls.add(data + 16), out.as_mut_ptr(), 16);
    Some(Reply { result: r32(data + 8), moved, data: out })
}

/// A command that gives an object: its session handle.
unsafe fn open_object(h: Handle, cmd: u32) -> Option<Handle> {
    request(h, cmd, &[], None).filter(|r| r.result == 0).and_then(|r| r.moved)
}

/// Copies the reports not yet in `sdmc:/kanso/reports/`. Returns how many were copied, or a reason it could not.
pub fn copy_new_reports() -> Result<usize, String> {
    let mut name = [0u8; 8];
    name[..6].copy_from_slice(b"erpt:r");
    let mut r: Handle = 0;
    unsafe {
        let rc = smGetServiceOriginal(&mut r, u64::from_le_bytes(name));
        if r_failed(rc) || r == 0 {
            return Err(alloc::format!("erpt:r not opened (0x{rc:x})"));
        }
    }
    sd_create_dir_all(DIR);
    let result = unsafe { copy_with(r) };
    unsafe {
        let _ = svcCloseHandle(r);
    }
    result
}

unsafe fn copy_with(r: Handle) -> Result<usize, String> {
    let mgr = open_object(r, 1).ok_or_else(|| String::from("erpt:r gave no manager"))?;
    let mut list = vec![0u8; LIST_SIZE];
    let listed = request(mgr, 0, &2u32.to_le_bytes(), Some(&mut list));
    let _ = svcCloseHandle(mgr);
    match listed {
        Some(rep) if rep.result == 0 => {}
        Some(rep) => return Err(alloc::format!("the report list was refused (0x{:x})", rep.result)),
        None => return Err(String::from("the report list could not be asked")),
    }
    let mut index = sd_read_file(INDEX).unwrap_or_default();
    let mut copied = 0usize;
    let mut buf = vec![0u8; READ_CHUNK];
    for info in parse_list(&list) {
        let path = alloc::format!("{DIR}/{}", file_name(&info));
        if sd_exists(&path) {
            continue;
        }
        let Some(rep) = open_object(r, 0) else {
            break;
        };
        let mut data: Vec<u8> = Vec::new();
        if request(rep, 0, &info.id, None).is_some_and(|x| x.result == 0) {
            while data.len() < MAX_REPORT {
                let Some(x) = request(rep, 1, &[], Some(&mut buf)) else {
                    break;
                };
                let got = u32::from_le_bytes([x.data[0], x.data[1], x.data[2], x.data[3]]) as usize;
                if x.result != 0 || got == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..got.min(buf.len())]);
            }
            let _ = request(rep, 4, &[], None);
        }
        let _ = svcCloseHandle(rep);
        if data.is_empty() {
            continue;
        }
        let _ = sd_write_file(&path, &data);
        let code = error_code(&data).unwrap_or_else(|| String::from("?"));
        let line = alloc::format!("{} {} {} {}\n", info.time, code, describe(&code), id_hex(&info.id));
        index.extend_from_slice(line.as_bytes());
        copied += 1;
    }
    if copied > 0 {
        let _ = sd_write_file(INDEX, &index);
    }
    Ok(copied)
}
