//! AArch64 ELF64 + `MOD0` dynamic linker with Shim Override Table for donor-free game loading.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::CStr;

use crate::nso::{rd32, rd64};

const R_AARCH64_NONE: u32 = 0;
const R_AARCH64_ABS64: u32 = 257;
const R_AARCH64_GLOB_DAT: u32 = 1025;
const R_AARCH64_JUMP_SLOT: u32 = 1026;
const R_AARCH64_RELATIVE: u32 = 1027;
const R_AARCH64_TLS_TPREL64: u32 = 1030;

const STB_GLOBAL: u8 = 1;
const STB_WEAK: u8 = 2;

#[derive(Clone, Debug)]
pub struct LinkReport {
    pub modules_linked: usize,
    pub relocs_applied: usize,
    pub shims_bound: usize,
    pub tls_relocs: usize,
    pub unresolved_count: usize,
    pub unresolved_sample: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct ElfModule {
    pub name: String,
    pub game_base: usize,
    pub mem_span: usize,
    pub symtab: usize,
    pub strtab: usize,
    pub strsz: usize,
    pub sym_count: usize,
    pub sysv_hash: usize,
    pub gnu_hash: usize,
    pub rela: usize,
    pub relasz: usize,
    pub jmprel: usize,
    pub pltrelsz: usize,
    pub relr: usize,
    pub relrsz: usize,
    pub init_fn: usize,
    pub init_array: usize,
    pub init_arraysz: usize,
    pub fini_array: usize,
    pub fini_arraysz: usize,
    pub is_sdk: bool,
}

impl ElfModule {
    /// Parses `MOD0` + `PT_DYNAMIC` from a mapped module slice/region starting at `game_base`.
    ///
    /// # Safety
    /// Caller must ensure `[game_base .. game_base + mem_span)` is valid mapped memory for reading
    /// and mapped `RW-` across relocation targets.
    pub unsafe fn parse(name: &str, game_base: usize, mem_span: usize) -> Result<Self, String> {
        let mem = core::slice::from_raw_parts(game_base as *const u8, mem_span);
        if mem.len() < 8 {
            return Err(format!("{name}: module too small"));
        }
        let mod0_off = rd32(mem, 4) as usize;
        if mod0_off.saturating_add(0x1C) > mem.len() || &mem[mod0_off..mod0_off + 4] != b"MOD0" {
            return Err(format!("{name}: missing MOD0 header"));
        }
        let dyn_rel = rd32(mem, mod0_off + 4) as i32 as isize;
        let dyn_off = (mod0_off as isize + dyn_rel) as usize;
        if dyn_off >= mem.len() {
            return Err(format!("{name}: PT_DYNAMIC out of bounds"));
        }

        let mut m = Self {
            name: String::from(name),
            game_base,
            mem_span,
            symtab: 0,
            strtab: 0,
            strsz: 0,
            sym_count: 0,
            sysv_hash: 0,
            gnu_hash: 0,
            rela: 0,
            relasz: 0,
            jmprel: 0,
            pltrelsz: 0,
            relr: 0,
            relrsz: 0,
            init_fn: 0,
            init_array: 0,
            init_arraysz: 0,
            fini_array: 0,
            fini_arraysz: 0,
            is_sdk: name.eq_ignore_ascii_case("sdk"),
        };

        let mut cur = dyn_off;
        while cur + 16 <= mem.len() {
            let tag = rd64(mem, cur) as i64;
            let val = rd64(mem, cur + 8) as usize;
            cur += 16;
            match tag {
                0 => break,
                2 => m.pltrelsz = val,
                4 => m.sysv_hash = val,
                5 => m.strtab = val,
                6 => m.symtab = val,
                7 => m.rela = val,
                8 => m.relasz = val,
                10 => m.strsz = val,
                12 => m.init_fn = val,
                23 => m.jmprel = val,
                25 => m.init_array = val,
                26 => m.fini_array = val,
                27 => m.init_arraysz = val,
                28 => m.fini_arraysz = val,
                35 => m.relrsz = val,
                36 => m.relr = val,
                0x6fff_fef5 => m.gnu_hash = val,
                _ => {}
            }
        }

        if m.sysv_hash != 0 && m.sysv_hash + 8 <= mem.len() {
            m.sym_count = rd32(mem, m.sysv_hash + 4) as usize;
        } else if m.gnu_hash != 0 && m.gnu_hash + 16 <= mem.len() {
            let nbuckets = rd32(mem, m.gnu_hash) as usize;
            let symoffset = rd32(mem, m.gnu_hash + 4) as usize;
            let bloom_size = rd32(mem, m.gnu_hash + 8) as usize;
            let buckets_off = m.gnu_hash + 16 + bloom_size * 8;
            if buckets_off + nbuckets * 4 <= mem.len() {
                let mut max_sym = symoffset;
                for i in 0..nbuckets {
                    let b = rd32(mem, buckets_off + i * 4) as usize;
                    if b > max_sym {
                        max_sym = b;
                    }
                }
                if max_sym >= symoffset {
                    let chains_off = buckets_off + nbuckets * 4;
                    let mut idx = max_sym;
                    loop {
                        let c_off = chains_off + (idx - symoffset) * 4;
                        if c_off + 4 > mem.len() {
                            break;
                        }
                        let val = rd32(mem, c_off);
                        idx += 1;
                        if (val & 1) != 0 {
                            break;
                        }
                    }
                    m.sym_count = idx;
                }
            }
        } else if m.symtab != 0 && m.strtab > m.symtab {
            m.sym_count = (m.strtab - m.symtab) / 24;
        }

        Ok(m)
    }

    fn mem(&self) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.game_base as *const u8, self.mem_span) }
    }

    fn sym_name(&self, st_name: u32) -> Option<&str> {
        let mem = self.mem();
        let start = self.strtab.checked_add(st_name as usize)?;
        if start >= mem.len() {
            return None;
        }
        let cstr = CStr::from_bytes_until_nul(&mem[start..]).ok()?;
        cstr.to_str().ok()
    }

    fn sym_entry(&self, idx: usize) -> Option<(u32, u8, u16, u64)> {
        let mem = self.mem();
        let off = self.symtab.checked_add(idx.checked_mul(24)?)?;
        if off + 24 > mem.len() {
            return None;
        }
        let st_name = rd32(mem, off);
        let st_info = mem[off + 4];
        let st_shndx = u16::from_le_bytes([mem[off + 6], mem[off + 7]]);
        let st_value = rd64(mem, off + 8);
        Some((st_name, st_info, st_shndx, st_value))
    }

    /// Looks up an exported (defined global/weak) symbol in this module.
    /// Returns `(resolved_addr, is_global)`.
    pub fn find_defined_symbol(&self, name: &str) -> Option<(usize, bool)> {
        if self.symtab == 0 || self.strtab == 0 {
            return None;
        }
        if self.gnu_hash != 0 {
            if let Some(hit) = self.lookup_gnu_hash(name) {
                return Some(hit);
            }
        }
        if self.sysv_hash != 0 {
            if let Some(hit) = self.lookup_sysv_hash(name) {
                return Some(hit);
            }
        }
        for idx in 1..self.sym_count {
            if let Some(hit) = self.match_defined_sym(idx, name) {
                return Some(hit);
            }
        }
        None
    }

    fn match_defined_sym(&self, idx: usize, name: &str) -> Option<(usize, bool)> {
        let (st_name, st_info, st_shndx, st_value) = self.sym_entry(idx)?;
        if st_shndx == 0 || st_value == 0 {
            return None;
        }
        let bind = st_info >> 4;
        if bind != STB_GLOBAL && bind != STB_WEAK {
            return None;
        }
        if self.sym_name(st_name) == Some(name) {
            return Some((self.game_base + st_value as usize, bind == STB_GLOBAL));
        }
        None
    }

    fn lookup_sysv_hash(&self, name: &str) -> Option<(usize, bool)> {
        let mem = self.mem();
        if self.sysv_hash + 8 > mem.len() {
            return None;
        }
        let nbuckets = rd32(mem, self.sysv_hash) as usize;
        let nchains = rd32(mem, self.sysv_hash + 4) as usize;
        if nbuckets == 0 {
            return None;
        }
        let buckets_off = self.sysv_hash + 8;
        let chains_off = buckets_off + nbuckets * 4;
        let h = elf_hash(name.as_bytes());
        let b_idx = (h as usize) % nbuckets;
        if buckets_off + (b_idx + 1) * 4 > mem.len() {
            return None;
        }
        let mut sym_idx = rd32(mem, buckets_off + b_idx * 4) as usize;
        let mut guard = 0usize;
        while sym_idx != 0 && sym_idx < nchains && guard < nchains {
            if let Some(hit) = self.match_defined_sym(sym_idx, name) {
                return Some(hit);
            }
            let c_off = chains_off + sym_idx * 4;
            if c_off + 4 > mem.len() {
                break;
            }
            sym_idx = rd32(mem, c_off) as usize;
            guard += 1;
        }
        None
    }

    fn lookup_gnu_hash(&self, name: &str) -> Option<(usize, bool)> {
        let mem = self.mem();
        if self.gnu_hash + 16 > mem.len() {
            return None;
        }
        let nbuckets = rd32(mem, self.gnu_hash) as usize;
        let symoffset = rd32(mem, self.gnu_hash + 4) as usize;
        let bloom_size = rd32(mem, self.gnu_hash + 8) as usize;
        if nbuckets == 0 {
            return None;
        }
        let buckets_off = self.gnu_hash + 16 + bloom_size * 8;
        let chains_off = buckets_off + nbuckets * 4;
        let h = gnu_hash(name.as_bytes());
        let b_idx = (h as usize) % nbuckets;
        if buckets_off + (b_idx + 1) * 4 > mem.len() {
            return None;
        }
        let mut sym_idx = rd32(mem, buckets_off + b_idx * 4) as usize;
        if sym_idx < symoffset {
            return None;
        }
        loop {
            let c_off = chains_off + (sym_idx - symoffset) * 4;
            if c_off + 4 > mem.len() {
                break;
            }
            let ch = rd32(mem, c_off);
            if ((ch ^ h) & !1u32) == 0 {
                if let Some(hit) = self.match_defined_sym(sym_idx, name) {
                    return Some(hit);
                }
            }
            if (ch & 1) != 0 {
                break;
            }
            sym_idx += 1;
        }
        None
    }
}

fn elf_hash(name: &[u8]) -> u32 {
    let mut h = 0u32;
    for &b in name {
        h = (h << 4).wrapping_add(b as u32);
        let g = h & 0xF000_0000;
        if g != 0 {
            h ^= g >> 24;
        }
        h &= !g;
    }
    h
}

fn gnu_hash(name: &[u8]) -> u32 {
    let mut h = 5381u32;
    for &b in name {
        h = h.wrapping_mul(33).wrapping_add(b as u32);
    }
    h
}

/// Multi-module dynamic linker with Shim Override Table checked before game exports.
pub struct Linker {
    modules: Vec<ElfModule>,
    shims: BTreeMap<String, usize>,
}

impl Linker {
    pub fn new() -> Self {
        Self {
            modules: Vec::new(),
            shims: BTreeMap::new(),
        }
    }

    pub fn add_module(&mut self, m: ElfModule) {
        self.modules.push(m);
    }

    pub fn register_shim(&mut self, symbol: &str, addr: usize) {
        self.shims.insert(String::from(symbol), addr);
    }

    pub fn modules(&self) -> &[ElfModule] {
        &self.modules
    }

    /// Resolves a symbol checking the Shim Override Table first, then all loaded modules.
    pub fn resolve_symbol(&self, name: &str) -> (Option<usize>, bool) {
        if let Some(&addr) = self.shims.get(name) {
            return (Some(addr), true);
        }
        (self.find_module_symbol(name), false)
    }

    /// Resolves a symbol across loaded game modules only (`STB_GLOBAL` preferred over `STB_WEAK`).
    pub fn find_module_symbol(&self, name: &str) -> Option<usize> {
        let mut weak_hit = None;
        for m in &self.modules {
            if let Some((addr, is_global)) = m.find_defined_symbol(name) {
                if is_global {
                    return Some(addr);
                }
                if weak_hit.is_none() {
                    weak_hit = Some(addr);
                }
            }
        }
        weak_hit
    }

    /// Applies `DT_RELR`, `DT_RELA`, and `DT_JMPREL` across all loaded modules.
    ///
    /// # Safety
    /// Every relocation target in each module must be mapped `RW-`.
    pub unsafe fn apply_relocations(&self) -> LinkReport {
        let mut report = LinkReport {
            modules_linked: self.modules.len(),
            relocs_applied: 0,
            shims_bound: 0,
            tls_relocs: 0,
            unresolved_count: 0,
            unresolved_sample: Vec::new(),
        };

        for m in &self.modules {
            let mem = core::slice::from_raw_parts(m.game_base as *const u8, m.mem_span);

            // 1. RELR compact relative relocations
            if m.relr != 0 && m.relrsz != 0 && m.relr < mem.len() {
                let end = m.relr.saturating_add(m.relrsz).min(mem.len());
                let mut p = m.relr;
                let mut where_off = 0usize;
                while p + 8 <= end {
                    let entry = rd64(mem, p);
                    p += 8;
                    if (entry & 1) == 0 {
                        where_off = entry as usize;
                        self.add_base_u64(m, where_off, &mut report);
                        where_off = where_off.saturating_add(8);
                    } else {
                        let mut bits = entry >> 1;
                        for i in 0..63 {
                            if (bits & 1) != 0 {
                                self.add_base_u64(m, where_off + i * 8, &mut report);
                            }
                            bits >>= 1;
                        }
                        where_off = where_off.saturating_add(63 * 8);
                    }
                }
            }

            // 2. RELA + JMPREL
            for (tab_off, tab_sz) in [(m.rela, m.relasz), (m.jmprel, m.pltrelsz)] {
                if tab_off == 0 || tab_sz == 0 || tab_off >= mem.len() {
                    continue;
                }
                let end = tab_off.saturating_add(tab_sz).min(mem.len());
                let mut p = tab_off;
                while p + 24 <= end {
                    let r_offset = rd64(mem, p) as usize;
                    let r_info = rd64(mem, p + 8);
                    let r_addend = rd64(mem, p + 16) as i64;
                    p += 24;

                    let r_type = (r_info & 0xFFFF_FFFF) as u32;
                    let sym_idx = (r_info >> 32) as usize;

                    match r_type {
                        R_AARCH64_NONE => {}
                        R_AARCH64_RELATIVE => {
                            if r_offset + 8 <= m.mem_span {
                                let val = (m.game_base as i64).wrapping_add(r_addend) as u64;
                                core::ptr::write_unaligned((m.game_base + r_offset) as *mut u64, val);
                                report.relocs_applied += 1;
                            }
                        }
                        R_AARCH64_ABS64 | R_AARCH64_GLOB_DAT | R_AARCH64_JUMP_SLOT => {
                            if r_offset + 8 > m.mem_span {
                                continue;
                            }
                            let resolved = if sym_idx == 0 {
                                Some((m.game_base, false))
                            } else if let Some((st_name, st_info, st_shndx, st_val)) =
                                m.sym_entry(sym_idx)
                            {
                                let name_opt = m.sym_name(st_name);
                                if let Some(name) = name_opt {
                                    let (sym_addr, is_shim) = self.resolve_symbol(name);
                                    if let Some(addr) = sym_addr {
                                        Some((addr, is_shim))
                                    } else if st_shndx != 0 && st_val != 0 {
                                        Some((m.game_base + st_val as usize, false))
                                    } else if (st_info >> 4) == STB_WEAK {
                                        Some((0, false))
                                    } else {
                                        report.unresolved_count += 1;
                                        if report.unresolved_sample.len() < 16 {
                                            report
                                                .unresolved_sample
                                                .push(format!("{}:{}", m.name, name));
                                        }
                                        None
                                    }
                                } else {
                                    None
                                }
                            } else {
                                None
                            };

                            if let Some((sym_addr, is_shim)) = resolved {
                                let val = (sym_addr as i64).wrapping_add(r_addend) as u64;
                                core::ptr::write_unaligned((m.game_base + r_offset) as *mut u64, val);
                                report.relocs_applied += 1;
                                if is_shim {
                                    report.shims_bound += 1;
                                }
                            }
                        }
                        R_AARCH64_TLS_TPREL64 => {
                            report.tls_relocs += 1;
                        }
                        _ => {}
                    }
                }
            }
        }

        report
    }

    unsafe fn add_base_u64(&self, m: &ElfModule, r_offset: usize, report: &mut LinkReport) {
        if r_offset + 8 <= m.mem_span {
            let ptr = (m.game_base + r_offset) as *mut u64;
            let cur = core::ptr::read_unaligned(ptr);
            core::ptr::write_unaligned(ptr, cur.wrapping_add(m.game_base as u64));
            report.relocs_applied += 1;
        }
    }

    /// Returns constructor addresses in initialization order (`sdk` -> `subsdk*` -> `main`).
    pub fn collect_init_arrays(&self) -> Vec<usize> {
        let mut order: Vec<&ElfModule> = Vec::with_capacity(self.modules.len());
        for m in &self.modules {
            if m.is_sdk {
                order.push(m);
            }
        }
        for m in &self.modules {
            if !m.is_sdk && !m.name.eq_ignore_ascii_case("main") {
                order.push(m);
            }
        }
        for m in &self.modules {
            if m.name.eq_ignore_ascii_case("main") {
                order.push(m);
            }
        }

        let mut fns = Vec::new();
        for m in order {
            if m.init_fn != 0 {
                fns.push(m.game_base + m.init_fn);
            }
            if m.init_array != 0 && m.init_arraysz >= 8 {
                let mem = m.mem();
                let end = m.init_array.saturating_add(m.init_arraysz).min(mem.len());
                let mut p = m.init_array;
                while p + 8 <= end {
                    let val = rd64(mem, p) as usize;
                    if val != 0 && val != usize::MAX {
                        fns.push(val);
                    }
                    p += 8;
                }
            }
        }
        fns
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nso::wr32;

    fn build_dyn_module_bytes(sym_name: &str, import_name: Option<&str>) -> alloc::vec::Vec<u8> {
        let mut buf = alloc::vec![0u8; 0x2000];
        // MOD0 at 0x100
        wr32(&mut buf, 4, 0x100);
        buf[0x100..0x104].copy_from_slice(b"MOD0");
        wr32(&mut buf, 0x104, 0x20); // DT_DYNAMIC at 0x120

        // STRTAB at 0x400: "\0<sym_name>\0<import_name>\0"
        let mut str_pos = 0x401usize;
        let sym_str_off = (str_pos - 0x400) as u32;
        buf[str_pos..str_pos + sym_name.len()].copy_from_slice(sym_name.as_bytes());
        str_pos += sym_name.len() + 1;
        let imp_str_off = if let Some(imp) = import_name {
            let off = (str_pos - 0x400) as u32;
            buf[str_pos..str_pos + imp.len()].copy_from_slice(imp.as_bytes());
            str_pos += imp.len() + 1;
            Some(off)
        } else {
            None
        };
        let strsz = str_pos - 0x400;

        // SYMTAB at 0x500: [0]=UNDEF, [1]=export, [2]=import(optional)
        let write_sym = |b: &mut [u8], idx: usize, name_off: u32, info: u8, shndx: u16, val: u64| {
            let o = 0x500 + idx * 24;
            wr32(b, o, name_off);
            b[o + 4] = info;
            b[o + 6..o + 8].copy_from_slice(&shndx.to_le_bytes());
            b[o + 8..o + 16].copy_from_slice(&val.to_le_bytes());
        };
        write_sym(&mut buf, 1, sym_str_off, (STB_GLOBAL << 4) | 2, 1, 0x900);
        let nsyms = if let Some(imp_off) = imp_str_off {
            write_sym(&mut buf, 2, imp_off, (STB_GLOBAL << 4) | 2, 0, 0);
            3usize
        } else {
            2usize
        };

        // SysV DT_HASH at 0x600: nbuckets=1, nchains=nsyms, bucket[0]=1, chain[1]=2...
        wr32(&mut buf, 0x600, 1);
        wr32(&mut buf, 0x604, nsyms as u32);
        wr32(&mut buf, 0x608, 1);
        if nsyms > 2 {
            wr32(&mut buf, 0x60C + 4, 2);
        }

        // RELA at 0x700:
        // [0] R_AARCH64_RELATIVE at 0xA00 (+0x800)
        // [1] (optional) R_AARCH64_JUMP_SLOT sym=2 at 0xA08
        let mut rela_sz = 24usize;
        buf[0x700..0x708].copy_from_slice(&0xA00u64.to_le_bytes());
        buf[0x708..0x710].copy_from_slice(&(R_AARCH64_RELATIVE as u64).to_le_bytes());
        buf[0x710..0x718].copy_from_slice(&0x800i64.to_le_bytes());
        if import_name.is_some() {
            rela_sz = 48;
            buf[0x718..0x720].copy_from_slice(&0xA08u64.to_le_bytes());
            let info = ((2u64) << 32) | (R_AARCH64_JUMP_SLOT as u64);
            buf[0x720..0x728].copy_from_slice(&info.to_le_bytes());
        }

        // PT_DYNAMIC at 0x120
        let dyn_entries = [
            (4i64, 0x600u64),
            (5, 0x400),
            (6, 0x500),
            (7, 0x700),
            (8, rela_sz as u64),
            (10, strsz as u64),
            (0, 0),
        ];
        for (i, (t, v)) in dyn_entries.iter().enumerate() {
            let o = 0x120 + i * 16;
            buf[o..o + 8].copy_from_slice(&t.to_le_bytes());
            buf[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
        }

        buf
    }

    #[test]
    fn links_modules_and_prioritizes_shim_override_table() {
        let mut sdk = build_dyn_module_bytes("_ZN2nn2fs8MountRomEPKcPvm", None);
        let mut main = build_dyn_module_bytes("nnMain", Some("_ZN2nn2fs8MountRomEPKcPvm"));

        let sdk_base = sdk.as_mut_ptr() as usize;
        let main_base = main.as_mut_ptr() as usize;

        let sdk_mod = unsafe { ElfModule::parse("sdk", sdk_base, sdk.len()).unwrap() };
        let main_mod = unsafe { ElfModule::parse("main", main_base, main.len()).unwrap() };

        let mut linker = Linker::new();
        linker.add_module(main_mod);
        linker.add_module(sdk_mod);
        linker.register_shim("_ZN2nn2fs8MountRomEPKcPvm", 0xDEAD_BEEF_1234);

        let report = unsafe { linker.apply_relocations() };
        assert_eq!(report.unresolved_count, 0);
        assert_eq!(report.shims_bound, 1);
        assert_eq!(
            rd64(&main, 0xA00),
            (main_base as u64) + 0x800
        );
        // Shim overrides sdk's MountRom symbol!
        assert_eq!(rd64(&main, 0xA08), 0xDEAD_BEEF_1234);
        // Original sdk symbol remains inspectable directly if shim wants to forward.
        assert_eq!(
            linker.find_module_symbol("_ZN2nn2fs8MountRomEPKcPvm"),
            Some(sdk_base + 0x900)
        );
    }
}
