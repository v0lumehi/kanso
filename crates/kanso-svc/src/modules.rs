//! Module address range registry and 39-bit guest address formatting.
//!
//! Matches `g_svc_mods`, `svc_find_module`, and `kanso_svc_register_module` in `kanso_svc.c`.

use alloc::format;
use alloc::string::String;
use core::fmt;

/// Mask for Horizon's 39-bit user address space (`(1 << 39) - 1`).
pub const ADDR_SPACE_39_MASK: u64 = (1u64 << 39) - 1;

/// Maximum number of registered NSO/module ranges.
pub const MAX_MODULES: usize = 16;

/// Masks an address into Horizon's 39-bit virtual address space.
#[inline]
pub const fn mask_addr_39(addr: u64) -> u64 {
    addr & ADDR_SPACE_39_MASK
}

/// Errors returned when registering a module range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModuleError {
    EmptyName,
    ZeroSpan,
    RegistryFull,
}

impl fmt::Display for ModuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ModuleError::EmptyName => f.write_str("module name cannot be empty"),
            ModuleError::ZeroSpan => f.write_str("module map span cannot be zero"),
            ModuleError::RegistryFull => f.write_str("module registry capacity reached"),
        }
    }
}

/// Registered module address range.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModuleRange {
    name: [u8; 32],
    name_len: u8,
    pub game_base: u64,
    pub map_span: usize,
}

impl ModuleRange {
    /// Returns the module name slice.
    pub fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..usize::from(self.name_len)]).unwrap_or("?")
    }

    /// Returns the exclusive end address using saturating arithmetic.
    #[inline]
    pub const fn end_addr(&self) -> u64 {
        self.game_base.saturating_add(self.map_span as u64)
    }

    /// Returns the offset inside this module if `masked_addr` falls within `[game_base, end_addr)`.
    #[inline]
    pub const fn offset_of(&self, masked_addr: u64) -> Option<u64> {
        if masked_addr >= self.game_base && masked_addr < self.end_addr() {
            Some(masked_addr - self.game_base)
        } else {
            None
        }
    }
}

/// Result of resolving an address against [`ModuleRegistry`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedAddr<'a> {
    pub module_name: Option<&'a str>,
    pub offset: u64,
    pub masked_addr: u64,
}

impl fmt::Display for ResolvedAddr<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.module_name {
            Some(name) => write!(f, "{name}+0x{:x}", self.offset),
            None => write!(f, "0x{:x}", self.masked_addr),
        }
    }
}

/// Bounded registry of loaded module address ranges.
#[derive(Clone, Debug)]
pub struct ModuleRegistry {
    entries: [Option<ModuleRange>; MAX_MODULES],
    count: usize,
}

impl Default for ModuleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ModuleRegistry {
    /// Creates an empty module registry.
    pub const fn new() -> Self {
        Self {
            entries: [None; MAX_MODULES],
            count: 0,
        }
    }

    /// Clears all registered modules.
    pub fn clear(&mut self) {
        self.entries = [None; MAX_MODULES];
        self.count = 0;
    }

    /// Returns the number of registered modules.
    pub const fn len(&self) -> usize {
        self.count
    }

    /// Returns `true` if no modules are registered.
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Registers a module range, truncating the name at 31 bytes if needed.
    pub fn register(
        &mut self,
        name: &str,
        game_base: u64,
        map_span: usize,
    ) -> Result<(), ModuleError> {
        if name.is_empty() {
            return Err(ModuleError::EmptyName);
        }
        if map_span == 0 {
            return Err(ModuleError::ZeroSpan);
        }
        if self.count >= MAX_MODULES {
            return Err(ModuleError::RegistryFull);
        }

        let mut buf = [0u8; 32];
        let mut len = 0usize;
        for ch in name.bytes() {
            if len >= buf.len() - 1 {
                break;
            }
            buf[len] = ch;
            len += 1;
        }

        self.entries[self.count] = Some(ModuleRange {
            name: buf,
            name_len: len as u8,
            game_base: mask_addr_39(game_base),
            map_span,
        });
        self.count += 1;
        Ok(())
    }

    /// Looks up `(module_name, offset)` for `addr` after masking to 39 bits.
    pub fn find(&self, addr: u64) -> Option<(&str, u64)> {
        let masked = mask_addr_39(addr);
        for entry in self.entries[..self.count].iter().flatten() {
            if let Some(off) = entry.offset_of(masked) {
                return Some((entry.name(), off));
            }
        }
        None
    }

    /// Looks up `addr` (masked to 39 bits), copying the NUL-terminated module name into
    /// `out_name` and returning `(name_len, offset_within_module)`.
    pub fn find_copy(&self, addr: u64, out_name: &mut [u8; 32]) -> Option<(usize, u64)> {
        let masked = mask_addr_39(addr);
        for entry in self.entries[..self.count].iter().flatten() {
            if let Some(off) = entry.offset_of(masked) {
                *out_name = entry.name;
                return Some((usize::from(entry.name_len), off));
            }
        }
        None
    }

    /// Resolves `addr` into a displayable [`ResolvedAddr`].
    pub fn resolve_addr(&self, addr: u64) -> ResolvedAddr<'_> {
        let masked_addr = mask_addr_39(addr);
        match self.find(masked_addr) {
            Some((name, offset)) => ResolvedAddr {
                module_name: Some(name),
                offset,
                masked_addr,
            },
            None => ResolvedAddr {
                module_name: None,
                offset: 0,
                masked_addr,
            },
        }
    }

    /// Formats `addr` as `<module>+0x<off>` or `0x<masked_addr>`.
    pub fn format_addr(&self, addr: u64) -> String {
        format!("{}", self.resolve_addr(addr))
    }

    /// Checks whether a `SetMemoryPermission` (`0x02`) or `SetMemoryAttribute` (`0x03`)
    /// call attempts to lock a registered module (kept RW by Kanso).
    pub fn check_rw_lock_request(
        &self,
        svc_id: u32,
        addr: u64,
        perm_or_mask: u32,
        attr_value: u32,
    ) -> Option<(&str, u64)> {
        let is_lock = match svc_id {
            0x02 => perm_or_mask == 1,
            0x03 => (perm_or_mask & 0x10) != 0 && (attr_value & 0x10) != 0,
            _ => false,
        };
        if !is_lock {
            return None;
        }
        self.find(addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_39bit_tags_and_resolves_module_offsets() {
        let mut reg = ModuleRegistry::new();
        reg.register("main", 0x0008_0000_0000, 0x0200_0000).unwrap();
        reg.register("subsdk0", 0x0009_0000_0000, 0x0050_0000)
            .unwrap();

        // Top bits (e.g. TBI / PAC tag) must be masked off cleanly (39-bit mask = 0x7F_FFFF_FFFF).
        let tagged = 0xAB00_0008_0001_2345u64;
        let resolved = reg.resolve_addr(tagged);
        assert_eq!(resolved.module_name, Some("main"));
        assert_eq!(resolved.offset, 0x0001_2345);
        assert_eq!(reg.format_addr(tagged), "main+0x12345");

        let unmapped = 0xFF00_0010_0000_1000u64;
        assert_eq!(reg.resolve_addr(unmapped).module_name, None);
        assert_eq!(reg.format_addr(unmapped), "0x1000001000");

        let mut name_buf = [0xAAu8; 32];
        let (nlen, off) = reg.find_copy(tagged, &mut name_buf).unwrap();
        assert_eq!(&name_buf[..nlen], b"main");
        assert_eq!(name_buf[nlen], 0);
        assert_eq!(off, 0x0001_2345);
        assert_eq!(reg.find_copy(unmapped, &mut name_buf), None);
    }

    #[test]
    fn detects_module_rw_lock_attempts() {
        let mut reg = ModuleRegistry::new();
        reg.register("rtld", 0x0071_0000_00, 0x10_0000).unwrap();

        // SetMemoryPermission(perm=1 == Read)
        assert_eq!(
            reg.check_rw_lock_request(0x02, 0x0071_0040_00, 1, 0),
            Some(("rtld", 0x4000))
        );
        // SetMemoryPermission(perm=3 == RW) is not a lock
        assert_eq!(reg.check_rw_lock_request(0x02, 0x0071_0040_00, 3, 0), None);
        // SetMemoryAttribute with bit 0x10 in both mask and value
        assert_eq!(
            reg.check_rw_lock_request(0x03, 0x0071_0080_00, 0x10, 0x10),
            Some(("rtld", 0x8000))
        );
    }

    #[test]
    fn validates_capacity_and_inputs() {
        let mut reg = ModuleRegistry::new();
        assert_eq!(
            reg.register("", 0x1000, 0x1000),
            Err(ModuleError::EmptyName)
        );
        assert_eq!(reg.register("m", 0x1000, 0), Err(ModuleError::ZeroSpan));
        for i in 0..MAX_MODULES {
            reg.register("mod", (i as u64 + 1) * 0x10_0000, 0x1000)
                .unwrap();
        }
        assert_eq!(
            reg.register("overflow", 0x9000_0000, 0x1000),
            Err(ModuleError::RegistryFull)
        );
        reg.clear();
        assert!(reg.is_empty());
    }
}
