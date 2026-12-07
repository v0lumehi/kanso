//! Zero-allocation fixed-size IPC session handle table for `.bss` placement.
//!
//! Matches `g_sessions[MAX_SESSIONS]` in `kanso_svc_ipc.c` with `const fn new()`.

use crate::sessions::{ServiceKind, SessionError, SessionRegistry, MAX_SESSIONS};

/// Fixed-size session entry (`Copy`, 36 bytes, suitable for static BSS arrays).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FixedSessionEntry {
    pub handle: u32,
    name: [u8; 28],
    name_len: u8,
}

impl FixedSessionEntry {
    const fn empty() -> Self {
        Self {
            handle: 0,
            name: [0u8; 28],
            name_len: 0,
        }
    }

    /// Returns the formatted session tag (e.g. `"sm:"`, `"fsp-srv.0"`).
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..usize::from(self.name_len)]).unwrap_or("?")
    }

    /// Returns `true` if this session is pinned against cursor eviction.
    pub fn is_pinned(&self) -> bool {
        ServiceKind::from_name(self.name()).is_pinned()
    }
}

/// Zero-allocation bounded registry of active IPC session handles (`MAX_SESSIONS` capacity).
#[derive(Clone, Debug)]
pub struct FixedSessionTable {
    slots: [FixedSessionEntry; MAX_SESSIONS],
    cursor: usize,
}

impl Default for FixedSessionTable {
    fn default() -> Self {
        Self::new()
    }
}

impl FixedSessionTable {
    /// Creates an empty fixed session table (`const fn` for `.bss` `SpinLock` placement).
    pub const fn new() -> Self {
        Self {
            slots: [FixedSessionEntry::empty(); MAX_SESSIONS],
            cursor: 0,
        }
    }

    /// Clears all tracked sessions and resets the eviction cursor.
    pub fn clear(&mut self) {
        self.slots.fill(FixedSessionEntry::empty());
        self.cursor = 0;
    }

    /// Registers or updates `handle`, evicting an unpinned slot if full.
    pub fn register(
        &mut self,
        handle: u32,
        prefix: &str,
        suffix: Option<&str>,
        cmd: Option<u32>,
    ) -> Result<(), SessionError> {
        if handle == 0 {
            return Err(SessionError::InvalidHandle);
        }

        let (name_buf, name_len) = SessionRegistry::format_tag(prefix, suffix, cmd);

        if let Some(existing) = self.slots.iter_mut().find(|s| s.handle == handle) {
            existing.name = name_buf;
            existing.name_len = name_len;
            return Ok(());
        }

        let slot = if let Some(free) = self.slots.iter().position(|s| s.handle == 0) {
            free
        } else {
            let mut evicted = None;
            for _ in 0..MAX_SESSIONS {
                let idx = self.cursor % MAX_SESSIONS;
                self.cursor = self.cursor.wrapping_add(1);
                if !self.slots[idx].is_pinned() {
                    evicted = Some(idx);
                    break;
                }
            }
            evicted.ok_or(SessionError::RegistryFull)?
        };

        self.slots[slot] = FixedSessionEntry {
            handle,
            name: name_buf,
            name_len,
        };
        Ok(())
    }

    /// Removes `handle` from the table, returning `true` if any slot matched.
    pub fn forget(&mut self, handle: u32) -> bool {
        if handle == 0 {
            return false;
        }
        let mut removed = false;
        for slot in &mut self.slots {
            if slot.handle == handle {
                *slot = FixedSessionEntry::empty();
                removed = true;
            }
        }
        removed
    }

    /// Copies the NUL-terminated session name for `handle` into `out` (or `"?"` if unknown),
    /// returning the byte length (excluding the trailing NUL).
    pub fn name_into(&self, handle: u32, out: &mut [u8; 28]) -> usize {
        if handle != 0 {
            if let Some(slot) = self.slots.iter().find(|s| s.handle == handle) {
                *out = slot.name;
                return usize::from(slot.name_len);
            }
        }
        out[0] = b'?';
        out[1] = 0;
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_sessions_const_new_register_forget_and_evict() {
        static TEST_TABLE_INIT: FixedSessionTable = FixedSessionTable::new();
        let mut tbl = FixedSessionTable::new();
        let _ = &TEST_TABLE_INIT;

        assert_eq!(
            tbl.register(0, "sm:", None, None),
            Err(SessionError::InvalidHandle)
        );
        tbl.register(0x10, "sm:", None, None).unwrap();
        tbl.register(0x20, "fsp-srv", None, Some(25)).unwrap();
        tbl.register(0x30, "~nA", Some("nifm:u"), None).unwrap();

        let mut buf = [0u8; 28];
        let len = tbl.name_into(0x20, &mut buf);
        assert_eq!(&buf[..len], b"fsp-srv.25");
        assert_eq!(buf[len], 0);

        let unk = tbl.name_into(0x999, &mut buf);
        assert_eq!(&buf[..unk], b"?");

        assert!(tbl.forget(0x20));
        assert!(!tbl.forget(0x20));

        // Fill remaining slots with unpinned sessions and verify pinned slot 0 ("sm:") survives eviction.
        tbl.clear();
        tbl.register(1, "sm:", None, None).unwrap();
        for i in 2..=(MAX_SESSIONS as u32) {
            tbl.register(i, "other", None, None).unwrap();
        }
        tbl.register(5000, "extra", None, None).unwrap();
        let sm_len = tbl.name_into(1, &mut buf);
        assert_eq!(&buf[..sm_len], b"sm:");
        let ev_len = tbl.name_into(2, &mut buf);
        assert_eq!(&buf[..ev_len], b"?");
        let ex_len = tbl.name_into(5000, &mut buf);
        assert_eq!(&buf[..ex_len], b"extra");
    }
}
