//! PreselectedUser virtual `IStorage` / `IStorageAccessor` domain objects.
//!
//! Matches `kanso_svc_handle_preselected_before` in `kanso_svc_stood.c`.

use crate::hipc::{
    self, encode_domain_answer_into, read_u32_le, read_u64_le, write_u32_le, write_u64_le,
    TLS_MSG_SIZE,
};
use alloc::vec::Vec;

pub const PRESEL_SLOTS: usize = 8;
pub const PRESEL_STORAGE_BASE: u32 = 0x4143_5300;
pub const PRESEL_ACCESSOR_BASE: u32 = 0x4143_4100;
pub const PRESEL_SIZE: usize = 0x88;
pub const PRESEL_MAGIC: u32 = 0xC794_97CA;
pub const PRESEL_RES_UNAVAIL: u32 = 0x0000_0480;
pub const PRESEL_RES_INVALID: u32 = 0x0000_0280;
pub const PRESEL_RES_OOB: u32 = 0x0000_0A80;

/// Zero-allocation result returned by [`PreselectedState::handle_domain_call_zero_alloc`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreselResult {
    NotPresel,
    Handled,
    WriteRecv { data: [u8; PRESEL_SIZE], len: usize },
}

/// PreselectedUser virtual `IStorage` / `IStorageAccessor` state.
#[derive(Clone, Debug)]
pub struct PreselectedState {
    storage_mask: u32,
    accessor_mask: u32,
    pub uid_lo: u64,
    pub uid_hi: u64,
    pub uid_valid: bool,
}

impl Default for PreselectedState {
    fn default() -> Self {
        Self::new(1, 0, true)
    }
}

impl PreselectedState {
    /// Creates a PreselectedUser state with an account UID.
    pub const fn new(uid_lo: u64, uid_hi: u64, uid_valid: bool) -> Self {
        Self {
            storage_mask: 0,
            accessor_mask: 0,
            uid_lo,
            uid_hi,
            uid_valid,
        }
    }

    /// Resets active storage and accessor masks.
    pub fn reset(&mut self) {
        self.storage_mask = 0;
        self.accessor_mask = 0;
    }

    fn alloc_slot(mask: &mut u32, base: u32) -> Option<u32> {
        for slot in 0..PRESEL_SLOTS {
            let bit = 1u32 << slot;
            if (*mask & bit) == 0 {
                *mask |= bit;
                return Some(base + slot as u32);
            }
        }
        None
    }

    /// Allocates a virtual `IStorage` domain object ID (`0x41435300..+8`).
    pub fn alloc_storage(&mut self) -> Option<u32> {
        Self::alloc_slot(&mut self.storage_mask, PRESEL_STORAGE_BASE)
    }

    /// Allocates a virtual `IStorageAccessor` domain object ID (`0x41434100..+8`).
    pub fn alloc_accessor(&mut self) -> Option<u32> {
        Self::alloc_slot(&mut self.accessor_mask, PRESEL_ACCESSOR_BASE)
    }

    /// Builds the `0x88`-byte `PreselectedUser` launch-parameter payload.
    pub fn build_payload(&self) -> [u8; PRESEL_SIZE] {
        let mut payload = [0u8; PRESEL_SIZE];
        write_u32_le(&mut payload, 0x00, PRESEL_MAGIC);
        payload[0x04] = 1;
        write_u64_le(&mut payload, 0x08, self.uid_lo);
        write_u64_le(&mut payload, 0x10, self.uid_hi);
        payload
    }

    /// Handles domain commands targeting virtual `IStorage` or `IStorageAccessor` objects.
    ///
    /// Returns `Some(copy_bytes)` if handled (where `copy_bytes` should be written to the
    /// guest receive buffer when `cmd == 11`). Returns `None` if `object` is not a virtual object.
    pub fn handle_domain_call(
        &mut self,
        msg: &mut [u8],
        kind: u32,
        object: u32,
        domain_off: usize,
        buf_size: u64,
    ) -> Option<Vec<u8>> {
        if (PRESEL_STORAGE_BASE..PRESEL_STORAGE_BASE + PRESEL_SLOTS as u32).contains(&object) {
            let slot = object - PRESEL_STORAGE_BASE;
            if kind == 2 {
                self.storage_mask &= !(1u32 << slot);
                let _ = encode_domain_answer_into(msg, 0, &[], None);
                return Some(Vec::new());
            }
            let active = (self.storage_mask & (1u32 << slot)) != 0;
            let magic = read_u32_le(msg, domain_off + 16);
            let cmd = read_u32_le(msg, domain_off + 24);
            if kind == 1
                && active
                && domain_off + 32 <= TLS_MSG_SIZE
                && magic == Some(hipc::SFCI_MAGIC)
                && cmd == Some(0)
            {
                let acc = self.alloc_accessor();
                let res = if acc.is_some() { 0 } else { PRESEL_RES_UNAVAIL };
                let _ = encode_domain_answer_into(msg, res, &[], acc);
                return Some(Vec::new());
            }
            let _ = encode_domain_answer_into(msg, PRESEL_RES_INVALID, &[], None);
            return Some(Vec::new());
        }

        if (PRESEL_ACCESSOR_BASE..PRESEL_ACCESSOR_BASE + PRESEL_SLOTS as u32).contains(&object) {
            let slot = object - PRESEL_ACCESSOR_BASE;
            if kind == 2 {
                self.accessor_mask &= !(1u32 << slot);
                let _ = encode_domain_answer_into(msg, 0, &[], None);
                return Some(Vec::new());
            }
            let active = (self.accessor_mask & (1u32 << slot)) != 0;
            let magic = read_u32_le(msg, domain_off + 16);
            let cmd = read_u32_le(msg, domain_off + 24);
            if kind == 1
                && active
                && domain_off + 32 <= TLS_MSG_SIZE
                && magic == Some(hipc::SFCI_MAGIC)
            {
                match cmd {
                    Some(0) => {
                        let out = (PRESEL_SIZE as u64).to_le_bytes();
                        let _ = encode_domain_answer_into(msg, 0, &out, None);
                        return Some(Vec::new());
                    }
                    Some(11) => {
                        let Some(raw_off) = read_u64_le(msg, domain_off + 32) else {
                            let _ = encode_domain_answer_into(msg, PRESEL_RES_INVALID, &[], None);
                            return Some(Vec::new());
                        };
                        let offset = raw_off as i64;
                        if offset < 0
                            || (offset as usize) > PRESEL_SIZE
                            || (buf_size > 0 && (offset as usize) >= PRESEL_SIZE)
                        {
                            let _ = encode_domain_answer_into(msg, PRESEL_RES_OOB, &[], None);
                            return Some(Vec::new());
                        }
                        let off_u = offset as usize;
                        let copy_len = (buf_size as usize).min(PRESEL_SIZE - off_u);
                        let payload = self.build_payload();
                        let slice = payload[off_u..off_u + copy_len].to_vec();
                        let _ = encode_domain_answer_into(msg, 0, &[], None);
                        return Some(slice);
                    }
                    _ => {}
                }
            }
            let _ = encode_domain_answer_into(msg, PRESEL_RES_INVALID, &[], None);
            return Some(Vec::new());
        }

        None
    }

    /// Zero-allocation version of [`PreselectedState::handle_domain_call`] matching
    /// `kanso_svc_handle_preselected_before` in `kanso_svc_stood.c` (including `buf_addr == 0` OOB check).
    pub fn handle_domain_call_zero_alloc(
        &mut self,
        msg: &mut [u8],
        kind: u32,
        object: u32,
        domain_off: usize,
        buf_addr: u64,
        buf_size: u64,
    ) -> PreselResult {
        if (PRESEL_STORAGE_BASE..PRESEL_STORAGE_BASE + PRESEL_SLOTS as u32).contains(&object) {
            let slot = object - PRESEL_STORAGE_BASE;
            if kind == 2 {
                self.storage_mask &= !(1u32 << slot);
                let _ = encode_domain_answer_into(msg, 0, &[], None);
                return PreselResult::Handled;
            }
            let active = (self.storage_mask & (1u32 << slot)) != 0;
            let magic = domain_off.checked_add(16).and_then(|o| read_u32_le(msg, o));
            let cmd = domain_off.checked_add(24).and_then(|o| read_u32_le(msg, o));
            if kind == 1
                && active
                && domain_off.saturating_add(32) <= TLS_MSG_SIZE
                && magic == Some(hipc::SFCI_MAGIC)
                && cmd == Some(0)
            {
                let acc = self.alloc_accessor();
                let res = if acc.is_some() { 0 } else { PRESEL_RES_UNAVAIL };
                let _ = encode_domain_answer_into(msg, res, &[], acc);
                return PreselResult::Handled;
            }
            let _ = encode_domain_answer_into(msg, PRESEL_RES_INVALID, &[], None);
            return PreselResult::Handled;
        }

        if (PRESEL_ACCESSOR_BASE..PRESEL_ACCESSOR_BASE + PRESEL_SLOTS as u32).contains(&object) {
            let slot = object - PRESEL_ACCESSOR_BASE;
            if kind == 2 {
                self.accessor_mask &= !(1u32 << slot);
                let _ = encode_domain_answer_into(msg, 0, &[], None);
                return PreselResult::Handled;
            }
            let active = (self.accessor_mask & (1u32 << slot)) != 0;
            let magic = domain_off.checked_add(16).and_then(|o| read_u32_le(msg, o));
            let cmd = domain_off.checked_add(24).and_then(|o| read_u32_le(msg, o));
            if kind == 1
                && active
                && domain_off.saturating_add(32) <= TLS_MSG_SIZE
                && magic == Some(hipc::SFCI_MAGIC)
            {
                match cmd {
                    Some(0) => {
                        let out = (PRESEL_SIZE as u64).to_le_bytes();
                        let _ = encode_domain_answer_into(msg, 0, &out, None);
                        return PreselResult::Handled;
                    }
                    Some(11) => {
                        if domain_off.saturating_add(40) > TLS_MSG_SIZE {
                            let _ = encode_domain_answer_into(msg, PRESEL_RES_INVALID, &[], None);
                            return PreselResult::Handled;
                        }
                        let Some(raw_off) = read_u64_le(msg, domain_off + 32) else {
                            let _ = encode_domain_answer_into(msg, PRESEL_RES_INVALID, &[], None);
                            return PreselResult::Handled;
                        };
                        let offset = raw_off as i64;
                        if offset < 0
                            || (offset as usize) > PRESEL_SIZE
                            || (buf_size > 0 && (offset as usize) >= PRESEL_SIZE)
                            || (buf_size > 0 && buf_addr == 0)
                        {
                            let _ = encode_domain_answer_into(msg, PRESEL_RES_OOB, &[], None);
                            return PreselResult::Handled;
                        }
                        let off_u = offset as usize;
                        let copy_len = (buf_size as usize).min(PRESEL_SIZE - off_u);
                        let payload = self.build_payload();
                        let mut data = [0u8; PRESEL_SIZE];
                        data[..copy_len].copy_from_slice(&payload[off_u..off_u + copy_len]);
                        let _ = encode_domain_answer_into(msg, 0, &[], None);
                        return PreselResult::WriteRecv {
                            data,
                            len: copy_len,
                        };
                    }
                    _ => {}
                }
            }
            let _ = encode_domain_answer_into(msg, PRESEL_RES_INVALID, &[], None);
            return PreselResult::Handled;
        }

        PreselResult::NotPresel
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_preselected_user_storage_and_accessor() {
        let mut presel = PreselectedState::new(0x1122_3344, 0x5566_7788, true);
        let sid = presel.alloc_storage().unwrap();
        assert_eq!(sid, PRESEL_STORAGE_BASE);

        let mut m = [0u8; TLS_MSG_SIZE];
        let d = 0x10usize;
        m[d] = 1;
        write_u32_le(&mut m, d + 4, sid);
        write_u32_le(&mut m, d + 16, hipc::SFCI_MAGIC);
        write_u32_le(&mut m, d + 24, 0);
        assert!(presel
            .handle_domain_call(&mut m, 1, sid, d, 0)
            .unwrap()
            .is_empty());
        let acc_id = read_u32_le(&m, 0x30).unwrap();
        assert_eq!(acc_id, PRESEL_ACCESSOR_BASE);

        m.fill(0);
        m[d] = 1;
        write_u32_le(&mut m, d + 4, acc_id);
        write_u32_le(&mut m, d + 16, hipc::SFCI_MAGIC);
        write_u32_le(&mut m, d + 24, 11);
        write_u64_le(&mut m, d + 32, 0);
        let payload = presel
            .handle_domain_call(&mut m, 1, acc_id, d, PRESEL_SIZE as u64)
            .unwrap();
        assert_eq!(payload.len(), PRESEL_SIZE);
        assert_eq!(read_u32_le(&payload, 0), Some(PRESEL_MAGIC));
        assert_eq!(read_u64_le(&payload, 8), Some(0x1122_3344));
        assert_eq!(read_u64_le(&payload, 16), Some(0x5566_7788));
    }

    #[test]
    fn rejects_oob_offsets_and_closes_slots() {
        let mut presel = PreselectedState::default();
        let sid = presel.alloc_storage().unwrap();
        let mut m = [0u8; TLS_MSG_SIZE];
        let d = 0x10usize;
        m[d] = 1;
        write_u32_le(&mut m, d + 4, sid);
        write_u32_le(&mut m, d + 16, hipc::SFCI_MAGIC);
        presel.handle_domain_call(&mut m, 1, sid, d, 0).unwrap();
        let acc_id = read_u32_le(&m, 0x30).unwrap();

        m.fill(0);
        m[d] = 1;
        write_u32_le(&mut m, d + 4, acc_id);
        write_u32_le(&mut m, d + 16, hipc::SFCI_MAGIC);
        write_u32_le(&mut m, d + 24, 11);
        write_u64_le(&mut m, d + 32, PRESEL_SIZE as u64);
        presel.handle_domain_call(&mut m, 1, acc_id, d, 16).unwrap();
        assert_eq!(read_u32_le(&m, 0x28), Some(PRESEL_RES_OOB));

        // Close both accessor and storage.
        presel.handle_domain_call(&mut m, 2, acc_id, d, 0).unwrap();
        presel.handle_domain_call(&mut m, 2, sid, d, 0).unwrap();
        assert_eq!(presel.alloc_storage(), Some(PRESEL_STORAGE_BASE));
    }

    #[test]
    fn zero_alloc_presel_handles_null_buf_oob_and_write_recv() {
        let mut presel = PreselectedState::new(0xAAAA, 0xBBBB, true);
        let sid = presel.alloc_storage().unwrap();
        let mut m = [0u8; TLS_MSG_SIZE];
        let d = 0x10usize;
        m[d] = 1;
        write_u32_le(&mut m, d + 4, sid);
        write_u32_le(&mut m, d + 16, hipc::SFCI_MAGIC);
        write_u32_le(&mut m, d + 24, 0);
        assert_eq!(
            presel.handle_domain_call_zero_alloc(&mut m, 1, sid, d, 0, 0),
            PreselResult::Handled
        );
        let acc_id = read_u32_le(&m, 0x30).unwrap();

        // Non-zero buf_size with buf_addr == 0 must yield PRESEL_RES_OOB
        m.fill(0);
        m[d] = 1;
        write_u32_le(&mut m, d + 4, acc_id);
        write_u32_le(&mut m, d + 16, hipc::SFCI_MAGIC);
        write_u32_le(&mut m, d + 24, 11);
        write_u64_le(&mut m, d + 32, 0);
        assert_eq!(
            presel.handle_domain_call_zero_alloc(&mut m, 1, acc_id, d, 0, 16),
            PreselResult::Handled
        );
        assert_eq!(read_u32_le(&m, 0x28), Some(PRESEL_RES_OOB));

        // Valid buf_addr yields WriteRecv
        m.fill(0);
        m[d] = 1;
        write_u32_le(&mut m, d + 4, acc_id);
        write_u32_le(&mut m, d + 16, hipc::SFCI_MAGIC);
        write_u32_le(&mut m, d + 24, 11);
        write_u64_le(&mut m, d + 32, 0);
        match presel.handle_domain_call_zero_alloc(&mut m, 1, acc_id, d, 0x1000_0000, 0x88) {
            PreselResult::WriteRecv { data, len } => {
                assert_eq!(len, PRESEL_SIZE);
                assert_eq!(read_u32_le(&data, 0), Some(PRESEL_MAGIC));
                assert_eq!(read_u64_le(&data, 8), Some(0xAAAA));
                assert_eq!(read_u64_le(&data, 16), Some(0xBBBB));
            }
            other => panic!("expected WriteRecv, got {other:?}"),
        }

        // Unrelated object returns NotPresel
        assert_eq!(
            presel.handle_domain_call_zero_alloc(&mut m, 1, 0x99, d, 0, 0),
            PreselResult::NotPresel
        );
    }
}
