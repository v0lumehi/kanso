//! Stood-in handle synthesis and offline service responder table.
//!
//! Matches `kanso_svc_stood.c` and SM/offline handling in `kanso_svc_ipc.c`.

pub use crate::presel::{
    PreselResult, PreselectedState, PRESEL_ACCESSOR_BASE, PRESEL_MAGIC, PRESEL_RES_INVALID,
    PRESEL_RES_OOB, PRESEL_RES_UNAVAIL, PRESEL_SIZE, PRESEL_SLOTS, PRESEL_STORAGE_BASE,
};

use crate::hipc::{
    self, encode_tipc_reply_into, find_magic, read_u32_le, write_u32_le, TipcReply, TLS_MSG_SIZE,
};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

/// Mask & tag identifying virtual stood-in handles (`0x4xxx_xxxx`).
pub const STOOD_HANDLE_MASK: u32 = 0xF000_0000;
pub const STOOD_HANDLE_TAG: u32 = 0x4000_0000;

/// Maximum simultaneously stood-in optional services.
pub const MAX_STOOD: usize = 24;

/// `ResultSessionClosed` returned on HIPC Close (2) or message type 15.
pub const RESULT_SESSION_CLOSED: u32 = 0xF601;

/// `sm:` NotAllowed result (`Module::SM (21) | (8 << 9)`).
pub const RESULT_SM_NOT_ALLOWED: u32 = 21 | (8 << 9);

/// `bcat` offline data unavailable result (`0x147A`).
pub const RESULT_BCAT_UNAVAIL: u32 = 0x147A;

/// Core services that must come from Horizon and are never stood in.
pub const CORE_SERVICE_PREFIXES: [&str; 15] = [
    "nv", "vi:", "dispdrv", "gsv", "hid", "fsp", "applet", "aud", "ldr", "sm:", "lm", "apm", "set",
    "time", "pl:",
];

/// Alternative service-name suffixes probed when `sm:GetService` returns `0x1015`.
pub const SM_FAMILY_SUFFIXES: [&str; 17] = [
    "", ":u", ":user", ":a", ":s", ":r", ":m", ":su", ":sc", ":c", ":e", ":app", ":u0", ":u1",
    ":sys", ":t", ":d",
];

/// Returns `true` if `handle` carries the stood-in handle tag (`0x4xxx_xxxx`).
#[inline]
pub const fn is_stood_handle(handle: u32) -> bool {
    (handle & STOOD_HANDLE_MASK) == STOOD_HANDLE_TAG
}

/// Returns `true` if `service` is a core Horizon service that must not be stood in.
pub fn is_core_service(service: &str) -> bool {
    CORE_SERVICE_PREFIXES
        .iter()
        .any(|prefix| service.starts_with(prefix))
}

/// Zero-allocation SM family candidate generator sharing the stem before `':'`.
///
/// Writes up to `SM_FAMILY_SUFFIXES.len()` 8-byte NUL-padded candidate names into `out`
/// and returns the number of candidates written (excluding `name` itself).
pub fn family_candidates_into(name: &str, out: &mut [[u8; 8]; SM_FAMILY_SUFFIXES.len()]) -> usize {
    let stem_len = name.find(':').unwrap_or(name.len()).min(8);
    let stem = &name.as_bytes()[..stem_len];
    let mut target_8 = [0u8; 8];
    for (i, &b) in name.as_bytes().iter().take(8).enumerate() {
        target_8[i] = b;
    }

    let mut count = 0usize;
    for suffix in SM_FAMILY_SUFFIXES {
        let mut cand = [0u8; 8];
        cand[..stem_len].copy_from_slice(stem);
        for (pos, &b) in (stem_len..).zip(suffix.as_bytes().iter()) {
            if pos >= 8 {
                break;
            }
            cand[pos] = b;
        }
        if cand != target_8 {
            out[count] = cand;
            count += 1;
        }
    }
    count
}

/// Generates SM family candidate names (8-byte padded) sharing the stem before `':'`.
pub fn family_candidates(name: &str) -> Vec<[u8; 8]> {
    let mut buf = [[0u8; 8]; SM_FAMILY_SUFFIXES.len()];
    let n = family_candidates_into(name, &mut buf);
    buf[..n].to_vec()
}

/// Static offline responder specification for known Horizon services.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OfflineRule {
    pub prefix: &'static str,
    pub mode: OfflineMode,
}

/// Offline service response behavior.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OfflineMode {
    ServiceManager,
    Nifm,
    LogManager,
    ParentalControls,
    Bcat,
    Friend,
    Prepo,
    Bsd,
    Sfdnsres,
    Nsd,
}

/// Built-in offline responder table covering core/optional services.
pub const OFFLINE_RULES: [OfflineRule; 10] = [
    OfflineRule {
        prefix: "sm:",
        mode: OfflineMode::ServiceManager,
    },
    OfflineRule {
        prefix: "nifm:u",
        mode: OfflineMode::Nifm,
    },
    OfflineRule {
        prefix: "lm",
        mode: OfflineMode::LogManager,
    },
    OfflineRule {
        prefix: "pctl:a",
        mode: OfflineMode::ParentalControls,
    },
    OfflineRule {
        prefix: "bcat:u",
        mode: OfflineMode::Bcat,
    },
    OfflineRule {
        prefix: "friend:u",
        mode: OfflineMode::Friend,
    },
    OfflineRule {
        prefix: "prepo:u",
        mode: OfflineMode::Prepo,
    },
    OfflineRule {
        prefix: "bsd",
        mode: OfflineMode::Bsd,
    },
    OfflineRule {
        prefix: "sfdnsres",
        mode: OfflineMode::Sfdnsres,
    },
    OfflineRule {
        prefix: "nsd",
        mode: OfflineMode::Nsd,
    },
];

/// Looks up the [`OfflineMode`] for a service name prefix, if known.
pub fn lookup_offline_mode(service: &str) -> Option<OfflineMode> {
    OFFLINE_RULES
        .iter()
        .find(|rule| service.starts_with(rule.prefix))
        .map(|rule| rule.mode)
}

/// Plain command response computed by [`StoodTable::eval_offline`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PlainResponse {
    pub handled: bool,
    pub result: u32,
    pub out0: u32,
    pub out1: u32,
    pub sleep_ns_hint: u64,
}

/// Outcome returned by [`StoodTable::answer_stood`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoodOutcome {
    pub rc: u32,
    pub bind_handle_as: Option<(u32, u8, usize)>,
    pub new_move_handle: Option<(u32, u8, usize)>,
    pub sleep_ns_hint: u64,
}

#[derive(Clone, Copy, Debug)]
struct StoodSlot {
    name: [u8; 9],
    calls: [u8; 256],
}

impl StoodSlot {
    const fn new() -> Self {
        Self {
            name: [0u8; 9],
            calls: [0u8; 256],
        }
    }
}

impl Default for StoodSlot {
    fn default() -> Self {
        Self::new()
    }
}

/// Pure-Rust stood-in service registry and responder table (`MAX_STOOD = 24`).
pub struct StoodTable {
    slots: [StoodSlot; MAX_STOOD],
    count: usize,
    next_handle: AtomicU32,
    next_object: AtomicU32,
    bsd_events: AtomicU32,
}

impl Default for StoodTable {
    fn default() -> Self {
        Self::new()
    }
}

impl StoodTable {
    /// Creates an empty stood-in table (`const fn` for `.bss` `SpinLock` placement).
    pub const fn new() -> Self {
        Self {
            slots: [StoodSlot::new(); MAX_STOOD],
            count: 0,
            next_handle: AtomicU32::new(0),
            next_object: AtomicU32::new(0),
            bsd_events: AtomicU32::new(0),
        }
    }

    /// Resets all stood-in slots and call saturation counters.
    pub fn reset(&mut self) {
        self.count = 0;
        for slot in &mut self.slots {
            slot.name = [0u8; 9];
            slot.calls = [0u8; 256];
        }
    }

    /// Synthesizes a new stood-in handle (`0x4000_0001..`).
    pub fn alloc_handle(&self) -> u32 {
        let seq = self.next_handle.fetch_add(1, Ordering::Relaxed) & 0x0FFF_FFFF;
        STOOD_HANDLE_TAG | (1 + seq)
    }

    /// Synthesizes a new stood-in domain object ID (`0x200, 0x300, ...`).
    pub fn alloc_object(&self) -> u32 {
        let seq = self.next_object.fetch_add(1, Ordering::Relaxed) & 0x3FFF;
        0x100 * (2 + seq)
    }

    /// Registers a refused optional service name, returning `(slot_index, stood_handle)`.
    pub fn register_stood(&mut self, service: &str) -> Option<(usize, u32)> {
        if self.count >= MAX_STOOD {
            return None;
        }
        let idx = self.count;
        self.count += 1;
        let mut name = [0u8; 9];
        for (i, &b) in service.as_bytes().iter().take(8).enumerate() {
            name[i] = b;
        }
        self.slots[idx].name = name;
        self.slots[idx].calls = [0u8; 256];
        Some((idx, self.alloc_handle()))
    }

    /// Formats the internal session tag (`~<kind><A..X><svc>`) matching `bind_stood_handle`.
    pub fn format_stood_tag(domain_kind: u8, index: usize, service: &str) -> ([u8; 16], usize) {
        let mut tag = [0u8; 16];
        tag[0] = b'~';
        tag[1] = match domain_kind {
            2 => b's',
            1 => b'd',
            _ => b'n',
        };
        tag[2] = b'A' + ((index % MAX_STOOD) as u8);
        let mut n = 3usize;
        for &b in service.as_bytes() {
            if n >= 12 {
                break;
            }
            tag[n] = b;
            n += 1;
        }
        (tag, n)
    }

    /// Evaluates plain responder rules matching `stood_plain` in `kanso_svc_stood.c`
    /// (`"bsd"`, `"sfdnsres"`, `"nsd"` only — optional services like `nifm:u`, `pctl:a`,
    /// `friend:u`, `prepo:u` still receive synthesized domain objects / handles).
    pub fn eval_stood_plain(&self, service: &str, cmd: u32) -> PlainResponse {
        if service.starts_with("bsd") {
            let mut resp = PlainResponse {
                handled: true,
                ..PlainResponse::default()
            };
            match cmd {
                0 | 1 | 19..=23 | 26 | 28 | 32 | 33 | 36 => {}
                31 => {
                    let ev = self.bsd_events.fetch_add(1, Ordering::Relaxed) & 0xFFF;
                    resp.out0 = 100 + ev;
                }
                24 => resp.out0 = 8,
                25 => {
                    resp.out0 = u32::MAX;
                    resp.out1 = 35;
                }
                5 | 6 => resp.sleep_ns_hint = 20_000_000,
                _ => {
                    resp.out0 = u32::MAX;
                    resp.out1 = 50;
                }
            }
            return resp;
        }
        if service.starts_with("sfdnsres") {
            return PlainResponse {
                handled: true,
                out0: 1,
                ..PlainResponse::default()
            };
        }
        if service.starts_with("nsd") {
            return PlainResponse {
                handled: true,
                ..PlainResponse::default()
            };
        }
        PlainResponse::default()
    }

    /// Evaluates plain/offline responder rules for `service` + `cmd`.
    pub fn eval_offline(&self, service: &str, cmd: u32) -> PlainResponse {
        match lookup_offline_mode(service) {
            Some(OfflineMode::ServiceManager) => PlainResponse {
                handled: true,
                result: if matches!(cmd, 2 | 3) {
                    RESULT_SM_NOT_ALLOWED
                } else {
                    0
                },
                ..PlainResponse::default()
            },
            Some(
                OfflineMode::Nifm
                | OfflineMode::LogManager
                | OfflineMode::ParentalControls
                | OfflineMode::Friend
                | OfflineMode::Prepo
                | OfflineMode::Nsd,
            ) => PlainResponse {
                handled: true,
                ..PlainResponse::default()
            },
            Some(OfflineMode::Bsd | OfflineMode::Sfdnsres) => self.eval_stood_plain(service, cmd),
            Some(OfflineMode::Bcat) | None => PlainResponse::default(),
        }
    }

    /// Answers a stood-in HIPC/CMIF/TIPC message in `msg[..0x100]` matching `kanso_svc_stood_answer`.
    pub fn answer_stood(&mut self, msg: &mut [u8], handle: u32, who: &str) -> StoodOutcome {
        if msg.len() < TLS_MSG_SIZE || !who.starts_with('~') || who.len() < 3 {
            return StoodOutcome {
                rc: RESULT_SESSION_CLOSED,
                ..StoodOutcome::default()
            };
        }

        let who_bytes = who.as_bytes();
        let w0 = read_u32_le(msg, 0).unwrap_or(0);
        let w1 = read_u32_le(msg, 4).unwrap_or(0);
        let msg_type = w0 & 0xFFFF;
        if msg_type == 2 || msg_type == 15 {
            return StoodOutcome {
                rc: RESULT_SESSION_CLOSED,
                ..StoodOutcome::default()
            };
        }

        let index = usize::from(who_bytes[2].wrapping_sub(b'A')) % MAX_STOOD;
        let sfci_off = find_magic(msg, *b"SFCI");
        let tipc = sfci_off.is_none() && msg_type >= u32::from(hipc::TIPC_CMD_BASE);
        let domain = !tipc && who_bytes[1] == b'd';
        let control = !tipc && (msg_type == 5 || msg_type == 7);
        let cmd = match sfci_off {
            Some(off) => read_u32_le(msg, off + 8).unwrap_or(u32::MAX),
            None if tipc => msg_type - u32::from(hipc::TIPC_CMD_BASE),
            None => u32::MAX,
        };

        let service = &who[3..];
        let mut copy = 0u32;
        let mut mv = 0u32;
        let mut word = 0u32;
        let mut object = 0u32;
        let mut result = 0u32;
        let mut out0 = 0u32;
        let mut out1 = 0u32;
        let mut sleep_ns_hint = 0u64;
        let mut bind_handle_as = None;

        let plain_resp = if control {
            PlainResponse::default()
        } else {
            self.eval_stood_plain(service, cmd)
        };
        if plain_resp.handled {
            result = plain_resp.result;
            out0 = plain_resp.out0;
            out1 = plain_resp.out1;
            sleep_ns_hint = plain_resp.sleep_ns_hint;
        }

        if control {
            match cmd {
                0 => {
                    word = 0x100;
                    bind_handle_as = Some((handle, 1, index));
                }
                1 | 2 | 4 => mv = self.alloc_handle(),
                3 => word = 0xFFFF,
                _ => {}
            }
        } else {
            let has_recv =
                ((w0 >> 24) & 15) != 0 || ((w0 >> 28) & 15) != 0 || ((w1 >> 10) & 15) != 0;

            let dom_off = if domain {
                sfci_off.and_then(|q| q.checked_sub(16))
            } else {
                None
            };
            let first = match dom_off {
                Some(d) => read_u32_le(msg, d + 4) == Some(0x100),
                None => who_bytes[1] == b'n',
            };
            let in_bytes = match (dom_off, sfci_off) {
                (Some(d), _) => u32::from(msg[d + 2]) | (u32::from(msg[d + 3]) << 8),
                (None, Some(q)) => (w1 & 0x3FF)
                    .saturating_mul(4)
                    .saturating_sub((q - 8) as u32),
                (None, None) => 0,
            };

            if service.starts_with("bcat") && !first && in_bytes >= 0x40 && !has_recv {
                result = RESULT_BCAT_UNAVAIL;
            }
            if domain && !has_recv && result == 0 && !plain_resp.handled {
                object = self.alloc_object();
            }
            let call_count = &mut self.slots[index].calls[(cmd & 255) as usize];
            if *call_count < 4 && !has_recv && result == 0 && !plain_resp.handled {
                *call_count += 1;
                copy = self.alloc_handle();
                if !domain {
                    mv = self.alloc_handle();
                }
            }
        }

        let new_move_handle = if mv != 0 {
            Some((mv, if control { u8::from(domain) } else { 2 }, index))
        } else {
            None
        };

        msg[..TLS_MSG_SIZE].fill(0);
        let mut o = 8usize;
        if copy != 0 || mv != 0 {
            write_u32_le(
                msg,
                8,
                (u32::from(copy != 0) << 1) | (u32::from(mv != 0) << 5),
            );
            o = 12;
            if copy != 0 {
                write_u32_le(msg, o, copy);
                o += 4;
            }
            if mv != 0 {
                write_u32_le(msg, o, mv);
                o += 4;
            }
        }

        if tipc {
            write_u32_le(msg, o, result);
            if plain_resp.handled {
                write_u32_le(msg, o + 4, out0);
                write_u32_le(msg, o + 8, out1);
            }
        } else {
            let mut d = hipc::align16(o);
            if domain && !control {
                write_u32_le(msg, d, u32::from(object != 0));
                d += 16;
            }
            write_u32_le(msg, d, hipc::SFCO_MAGIC);
            write_u32_le(msg, d + 8, result);
            let payload0 = if control {
                word
            } else if plain_resp.handled {
                out0
            } else {
                object
            };
            write_u32_le(msg, d + 16, payload0);
            if plain_resp.handled {
                write_u32_le(msg, d + 20, out1);
            }
        }

        let w1_out =
            (if copy != 0 || mv != 0 { 0x8000_0000 } else { 0 }) | (((0xF0 - o) / 4) as u32);
        write_u32_le(msg, 4, w1_out);

        StoodOutcome {
            rc: 0,
            bind_handle_as,
            new_move_handle,
            sleep_ns_hint,
        }
    }

    /// Encodes a refused `sm:GetService` fallback response when a stood-in handle was allocated.
    pub fn encode_sm_stood_reply(msg: &mut [u8], mine: u32, has_sfci: bool) {
        if msg.len() < TLS_MSG_SIZE {
            return;
        }
        msg[..TLS_MSG_SIZE].fill(0);
        if has_sfci {
            write_u32_le(msg, 8, 1 << 5);
            write_u32_le(msg, 12, mine);
            write_u32_le(msg, 4, 0x8000_0000 | 8);
            write_u32_le(msg, 16, hipc::SFCO_MAGIC);
        } else {
            let _ = encode_tipc_reply_into(
                msg,
                &TipcReply {
                    result: 0,
                    data: &[],
                    copy_handles: &[],
                    move_handles: &[mine],
                },
            );
        }
    }
}

#[cfg(test)]
#[path = "tests/stood_tests.rs"]
mod tests;
