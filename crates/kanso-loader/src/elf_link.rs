//! AArch64 ELF64 + `MOD0` dynamic linker with Shim Override Table for donor-free game loading.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::CStr;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::nso::{align_up, rd32, rd64, wr32};

const R_AARCH64_NONE: u32 = 0;
const R_AARCH64_ABS64: u32 = 257;
const R_AARCH64_GLOB_DAT: u32 = 1025;
const R_AARCH64_JUMP_SLOT: u32 = 1026;
const R_AARCH64_RELATIVE: u32 = 1027;
const R_AARCH64_TLS_TPREL64: u32 = 1030;

const STB_GLOBAL: u8 = 1;
const STB_WEAK: u8 = 2;

/// Which relocations one pass over the modules applies.
#[derive(Clone, Copy)]
enum Pass {
    /// Every relocation of every module: the link at boot.
    All,
    /// Every relocation of the module at this index (just added), and in the other modules only the
    /// symbol references that now resolve into it.
    Added(usize),
}

#[derive(Clone, Debug)]
pub struct LinkReport {
    pub modules_linked: usize,
    pub relocs_applied: usize,
    pub cross_mod_relocs: usize,
    pub shims_bound: usize,
    pub tls_relocs: usize,
    pub unresolved_count: usize,
    pub unresolved_sample: Vec<String>,
}

/// Contiguous virtual placement an NSO module would occupy under HOS (`ldr:ro` mod0 layout).
#[derive(Clone, Debug)]
pub struct HosModSpan {
    pub name: &'static str,
    pub hos_off: u64,
    pub hos_span: u64,
}

/// Indirect jump table stored in a module's RW `.bss` for out-of-range cross-module branches.
#[derive(Clone, Debug)]
pub struct CrossModTable {
    pub table_voff: usize,
    pub targets_hos_addr: Vec<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct CrossModPatchReport {
    pub sites_patched: usize,
    pub veneers_emitted: usize,
    pub skipped_sites: usize,
    pub extra_bss_bytes: usize,
    pub table: Option<CrossModTable>,
}

#[derive(Clone, Debug)]
pub struct ElfModule {
    pub name: String,
    pub game_base: usize,
    pub mem_span: usize,
    pub hos_off: u64,
    pub hos_span: u64,
    pub cross_mod_table: Option<CrossModTable>,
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
    pub fini_fn: usize,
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
            hos_off: 0,
            hos_span: 0,
            cross_mod_table: None,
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
            fini_fn: 0,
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
                13 => m.fini_fn = val,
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

    /// Names of the undefined (imported) symbols, in symbol-table order.
    pub fn imports(&self) -> Vec<&str> {
        let mut v = Vec::new();
        if self.symtab == 0 || self.strtab == 0 {
            return v;
        }
        for i in 1..self.sym_count {
            let Some((st_name, _, st_shndx, _)) = self.sym_entry(i) else {
                continue;
            };
            if st_shndx != 0 {
                continue;
            }
            if let Some(n) = self.sym_name(st_name).filter(|n| !n.is_empty()) {
                v.push(n);
            }
        }
        v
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
            return self.lookup_gnu_hash(name);
        }
        if self.sysv_hash != 0 {
            return self.lookup_sysv_hash(name);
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

    /// Returns static constructor addresses for this module (`DT_INIT`, or `DT_INIT_ARRAY` entries).
    pub fn collect_init_fns(&self) -> Vec<usize> {
        let mut fns = Vec::new();
        if self.init_fn != 0 {
            fns.push(self.game_base + self.init_fn);
        } else if self.init_array != 0 && self.init_arraysz >= 8 {
            let mem = self.mem();
            let end = self.init_array.saturating_add(self.init_arraysz).min(mem.len());
            let mut p = self.init_array;
            while p + 8 <= end {
                let val = rd64(mem, p) as usize;
                if val != 0 && val != usize::MAX {
                    fns.push(val);
                }
                p += 8;
            }
        }
        fns
    }

    /// Returns static destructor addresses for this module (`DT_FINI`, or `DT_FINI_ARRAY` in reverse order).
    pub fn collect_fini_fns(&self) -> Vec<usize> {
        let mut fns = Vec::new();
        if self.fini_fn != 0 {
            fns.push(self.game_base + self.fini_fn);
        } else if self.fini_array != 0 && self.fini_arraysz >= 8 {
            let mem = self.mem();
            let end = self.fini_array.saturating_add(self.fini_arraysz).min(mem.len());
            let count = (end.saturating_sub(self.fini_array)) / 8;
            for i in (0..count).rev() {
                let val = rd64(mem, self.fini_array + i * 8) as usize;
                if val != 0 && val != usize::MAX {
                    fns.push(val);
                }
            }
        }
        fns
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

#[derive(Clone, Debug)]
pub struct InlineHookReport {
    pub patched_count: usize,
    pub skipped_count: usize,
    pub next_header_off: usize,
    pub sample: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct SvcPatchReport {
    pub patched_count: usize,
    pub far_count: usize,
    pub skipped_count: usize,
    pub next_header_off: usize,
}

/// Scans `.text` in `nro_buf` (`0x1000 .. 0x1000 + min(text_size_raw, ro_start)`) and redirects
/// AArch64 `SVC #n` (`n != 0x36`, `n < 0xC0`) to 24-byte thunks in the NRO0 header page (`0x80..`)
/// or the tail of the `.text` page for `>128 MiB` modules, branching to `*lit == svc_entry_addr`.
pub fn patch_nro_svc_thunks(
    nro_buf: &mut [u8],
    text_size_raw: usize,
    ro_start: usize,
    svc_entry_addr: usize,
) -> SvcPatchReport {
    let mut report = SvcPatchReport { patched_count: 0, far_count: 0, skipped_count: 0, next_header_off: 0x200 };
    if svc_entry_addr == 0 || nro_buf.len() <= 0x1000 {
        return report;
    }

    let text_limit = 0x1000usize.saturating_add(text_size_raw.min(ro_start)).min(nro_buf.len()) & !3usize;
    if text_limit <= 0x1000 {
        return report;
    }

    const NEAR_BASE: usize = 0x80;
    const MAX_NEAR_SLOTS: usize = (0x1000 - NEAR_BASE - 8) / 24;
    const BRANCH_REACH: isize = 0x0800_0000; // +-128 MiB

    let mut near_sites: Vec<(usize, u32)> = Vec::new();
    let mut far_sites: Vec<(usize, u32)> = Vec::new();

    let mut site = 0x1000usize;
    while site + 4 <= text_limit {
        let insn = rd32(nro_buf, site);
        if (insn & 0xFFE0_001F) == 0xD400_0001 {
            let svc_num = (insn >> 5) & 0xFFFF;
            // SynchronizePreemptionState (0x36) must execute directly without runtime stack switches.
            if svc_num < 0xC0 && svc_num != 0x36 {
                let far_from_near = (site as isize - NEAR_BASE as isize) >= BRANCH_REACH;
                if !far_from_near && near_sites.len() < MAX_NEAR_SLOTS {
                    near_sites.push((site, svc_num));
                } else {
                    far_sites.push((site, svc_num));
                }
            }
        }
        site += 4;
    }

    let near_lit = NEAR_BASE + near_sites.len() * 24;
    if !near_sites.is_empty() {
        let entry_bytes = (svc_entry_addr as u64).to_le_bytes();
        nro_buf[near_lit..near_lit + 8].copy_from_slice(&entry_bytes);
        report.next_header_off = align_up(near_lit + 8, 16).max(0x200);
    }

    let far_base = align_up(text_limit, 8);
    let ro_limit = 0x1000usize.saturating_add(ro_start).min(nro_buf.len());
    let avail_far_bytes = ro_limit.saturating_sub(far_base);
    let max_far_slots = if avail_far_bytes >= 32 { (avail_far_bytes - 8) / 24 } else { 0 };
    if far_sites.len() > max_far_slots {
        report.skipped_count += far_sites.len() - max_far_slots;
        far_sites.truncate(max_far_slots);
    }
    let far_lit = far_base + far_sites.len() * 24;
    if !far_sites.is_empty() {
        let entry_bytes = (svc_entry_addr as u64).to_le_bytes();
        nro_buf[far_lit..far_lit + 8].copy_from_slice(&entry_bytes);
    }

    let emit_thunk = |buf: &mut [u8], here: usize, lit: usize, call_site: usize, svc_num: u32| -> bool {
        let to_delta = here as isize - call_site as isize;
        let back_delta = (call_site as isize + 4) - (here as isize + 20);
        let lit_delta = lit as isize - (here as isize + 8);
        if !(-BRANCH_REACH..BRANCH_REACH).contains(&to_delta)
            || !(-BRANCH_REACH..BRANCH_REACH).contains(&back_delta)
            || lit_delta.abs() >= 0x10_0000
        {
            return false;
        }
        wr32(buf, here, 0xA9BF_7BF0); // stp x16, x30, [sp, #-16]!
        wr32(buf, here + 4, 0x5280_0010 | (svc_num << 5)); // mov w16, #svc_num
        wr32(buf, here + 8, 0x5800_001E | ((((lit_delta >> 2) as u32) & 0x7FFFF) << 5)); // ldr x30, lit
        wr32(buf, here + 12, 0xD63F_03C0); // blr x30
        wr32(buf, here + 16, 0xA8C1_7BF0); // ldp x16, x30, [sp], #16
        wr32(buf, here + 20, 0x1400_0000 | (((back_delta >> 2) as u32) & 0x03FF_FFFF)); // b site + 4
        wr32(buf, call_site, 0x1400_0000 | (((to_delta >> 2) as u32) & 0x03FF_FFFF)); // b here
        true
    };

    for (idx, (call_site, svc_num)) in near_sites.into_iter().enumerate() {
        let here = NEAR_BASE + idx * 24;
        if emit_thunk(nro_buf, here, near_lit, call_site, svc_num) {
            report.patched_count += 1;
        } else {
            report.skipped_count += 1;
        }
    }
    for (idx, (call_site, svc_num)) in far_sites.into_iter().enumerate() {
        let here = far_base + idx * 24;
        if emit_thunk(nro_buf, here, far_lit, call_site, svc_num) {
            report.patched_count += 1;
            report.far_count += 1;
        } else {
            report.skipped_count += 1;
        }
    }

    report
}

fn is_abort_or_fatal_symbol(name: &str) -> bool {
    name.starts_with("_ZN2nn4diag6detail5Abort")
        || name.starts_with("_ZN2nn4diag6detail9AbortImpl")
        || name.starts_with("_ZN2nn4diag6detail10VAbortImpl")
        || name.starts_with("_ZN2nn4diag6detail13AbortByResult")
        || name.starts_with("_ZN2nn5fatal")
        || name == "nndiagAbort"
}

/// Returns `true` for optional SDK/middleware import prefixes that can safely fall back
/// to a no-op stub returning `0` when no module or shim defines them.
pub fn is_optional_import_symbol(name: &str) -> bool {
    const PREFIXES: [&str; 8] = [
        "EOS_",
        "_ZN2nn4bcat",
        "_ZN2nn7friends",
        "_ZN2nn5prepo",
        "_ZN2nn3web",
        "_ZN2nn4npns",
        "_ZN2nn3pctl",
        "_ZN2nn3ssl",
    ];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

unsafe extern "C" fn optional_import_noop_stub() -> usize {
    0
}

/// Multi-module dynamic linker with Shim Override Table checked before game exports.
pub struct Linker {
    modules: Vec<ElfModule>,
    shims: BTreeMap<String, usize>,
    /// Wrappers: a symbol, the wrapper bound to the imports of other modules, and the slot that gets the
    /// game's own function. See [`Linker::register_wrapper`].
    wrappers: BTreeMap<String, (usize, &'static AtomicUsize)>,
}

/// What one symbol relocation binds to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Binding {
    /// A shim of the loader.
    Shim(usize),
    /// A wrapper of the loader; the game's own function goes into the wrapper's slot.
    Wrapper { wrapper: usize, original: usize },
    /// A game export, or nothing.
    Export(Option<usize>),
}

/// The binding of a relocation to symbol `name`: a shim first; a wrapper only for an import (`is_import`: the
/// module does not define the symbol) of a symbol another module exports; else the export.
pub(crate) fn bind(shim: Option<usize>, wrapper: Option<usize>, export: Option<usize>, is_import: bool) -> Binding {
    if let Some(addr) = shim {
        return Binding::Shim(addr);
    }
    match (wrapper, export) {
        (Some(w), Some(original)) if is_import => Binding::Wrapper { wrapper: w, original },
        _ => Binding::Export(export),
    }
}

impl Default for Linker {
    fn default() -> Self {
        Self::new()
    }
}

impl Linker {
    pub fn new() -> Self {
        Self { modules: Vec::new(), shims: BTreeMap::new(), wrappers: BTreeMap::new() }
    }

    pub fn add_module(&mut self, m: ElfModule) {
        self.modules.push(m);
    }

    /// Removes every module whose `game_base` lies in `[base, base + span)`. Returns how many were removed.
    ///
    /// Must be called before `ldrRoUnloadNro` unmaps a dynamic module so later `link_added_module` and
    /// `resolve_symbol` calls never read `.dynsym`/`.rela` from unmapped or reused memory (Super Smash
    /// Bros. Ultimate character select, run `2026-12-12-ssbu64`).
    pub fn remove_module_by_base(&mut self, base: usize, span: usize) -> usize {
        let end = base.saturating_add(span);
        let before = self.modules.len();
        self.modules.retain(|m| !(m.game_base >= base && m.game_base < end));
        before - self.modules.len()
    }

    /// Every symbol in the Shim Override Table.
    pub fn shim_names(&self) -> impl Iterator<Item = &str> {
        self.shims.keys().map(String::as_str)
    }

    pub fn register_shim(&mut self, symbol: &str, addr: usize) {
        self.shims.insert(String::from(symbol), addr);
    }

    /// Binds the imports of `symbol` in the modules that do not define it to `wrapper`, and stores the
    /// address of the game's own function in `original` at the link, for the wrapper to call. Unlike a shim,
    /// the defining module is not changed: no branch over its first instruction (`movie_trace.rs`), so its
    /// own calls and the wrapper's call reach the real function. Without a module that exports the symbol,
    /// nothing is bound to the wrapper.
    pub fn register_wrapper(&mut self, symbol: &str, wrapper: usize, original: &'static AtomicUsize) {
        self.wrappers.insert(String::from(symbol), (wrapper, original));
    }

    pub fn modules(&self) -> &[ElfModule] {
        &self.modules
    }

    /// Translates a HOS-contiguous module offset (`hos_addr`) into the runtime mapped address
    /// inside whichever loaded `ElfModule` owns that HOS span.
    pub fn resolve_hos_addr(&self, hos_addr: u64) -> Option<u64> {
        for m in &self.modules {
            if m.hos_span > 0 && hos_addr >= m.hos_off && hos_addr < m.hos_off + m.hos_span {
                return Some(m.game_base as u64 + (hos_addr - m.hos_off));
            }
        }
        None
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

    /// At boot index all exports. For an added module only its exports can change
    /// earlier relocations; rebuilding the entire index stalls the game under SHIM.
    fn build_export_index(&self, pass: Pass) -> BTreeMap<&str, (usize, bool)> {
        let mut exports: BTreeMap<&str, (usize, bool)> = BTreeMap::new();
        let modules = match pass {
            Pass::All => &self.modules[..],
            Pass::Added(i) => self.modules.get(i).map(core::slice::from_ref).unwrap_or_default(),
        };
        for m in modules {
            if m.symtab == 0 || m.strtab == 0 {
                continue;
            }
            for idx in 1..m.sym_count {
                let Some((st_name, st_info, st_shndx, st_value)) = m.sym_entry(idx) else {
                    continue;
                };
                if st_shndx == 0 || st_value == 0 {
                    continue;
                }
                let bind = st_info >> 4;
                if bind != STB_GLOBAL && bind != STB_WEAK {
                    continue;
                }
                let Some(name) = m.sym_name(st_name) else {
                    continue;
                };
                let is_global = bind == STB_GLOBAL;
                let addr = m.game_base + st_value as usize;
                match exports.get_mut(name) {
                    None => {
                        exports.insert(name, (addr, is_global));
                    }
                    Some(prev) if !prev.1 && is_global => {
                        *prev = (addr, true);
                    }
                    Some(_) => {}
                }
            }
        }
        exports
    }

    /// Applies `DT_RELR`, `DT_RELA`, and `DT_JMPREL` across all loaded modules.
    ///
    /// # Safety
    /// Every relocation target in each module must be mapped `RW-`.
    pub unsafe fn apply_relocations(&self) -> LinkReport {
        self.apply_relocations_with_progress(&mut |_, _, _, _| {})
    }

    /// Applies `DT_RELR`, `DT_RELA`, and `DT_JMPREL` across all loaded modules with live progress callbacks.
    ///
    /// # Safety
    /// Every relocation target in each module must be mapped `RW-`.
    pub unsafe fn apply_relocations_with_progress(
        &self,
        on_progress: &mut impl FnMut(&str, usize, usize, usize),
    ) -> LinkReport {
        self.relocate(Pass::All, on_progress)
    }

    /// Links the module at `idx`, added after the boot link (`nn::ro::LoadModule`): all of its own
    /// relocations, and in the modules linked before only the symbol references that now resolve into it.
    /// The earlier modules are not relocated again: `DT_RELR` adds the base to the word in place, so a second
    /// pass breaks every such pointer, and `DT_RELA` would reset words the running game has changed. Tears
    /// of the Kingdom died at its first `LoadModule` when the whole link ran again (run 2026-12-09-totk16).
    ///
    /// # Safety
    /// Every relocation target of the module at `idx`, and every symbol reference target in the other
    /// modules, must be mapped `RW-`.
    pub unsafe fn link_added_module(&self, idx: usize) -> LinkReport {
        self.relocate(Pass::Added(idx), &mut |_, _, _, _| {})
    }

    unsafe fn relocate(&self, pass: Pass, on_progress: &mut impl FnMut(&str, usize, usize, usize)) -> LinkReport {
        let mut report = LinkReport {
            modules_linked: self.modules.len(),
            relocs_applied: 0,
            cross_mod_relocs: 0,
            shims_bound: 0,
            tls_relocs: 0,
            unresolved_count: 0,
            unresolved_sample: Vec::new(),
        };

        let exports = self.build_export_index(pass);
        // Cache only the names actually referenced in this pass. No borrowed
        // name or address may survive unloading and remapping an NRO.
        let mut resolved_names = BTreeMap::new();
        let mod_total = self.modules.len();
        let mut next_tick = 32_768usize;

        for (mod_idx, m) in self.modules.iter().enumerate() {
            on_progress(&m.name, mod_idx + 1, mod_total, report.relocs_applied);
            let mem = core::slice::from_raw_parts(m.game_base as *const u8, m.mem_span);
            let (full, bind_to) = match pass {
                Pass::All => (true, None),
                Pass::Added(i) if i == mod_idx => (true, None),
                Pass::Added(i) => match self.modules.get(i) {
                    Some(n) => (false, Some((n.game_base, n.game_base + n.mem_span))),
                    None => continue,
                },
            };

            // 1. RELR compact relative relocations
            if full && m.relr != 0 && m.relrsz != 0 && m.relr < mem.len() {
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
                    if report.relocs_applied >= next_tick {
                        on_progress(&m.name, mod_idx + 1, mod_total, report.relocs_applied);
                        while next_tick <= report.relocs_applied {
                            next_tick += 32_768;
                        }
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
                            if full && r_offset + 8 <= m.mem_span {
                                let cross_target = if m.hos_span > 0 && (r_addend < 0 || (r_addend as u64) > m.hos_span)
                                {
                                    let hos_target = (m.hos_off as i64).wrapping_add(r_addend);
                                    if hos_target >= 0 {
                                        self.resolve_hos_addr(hos_target as u64)
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                let val = if let Some(addr) = cross_target {
                                    report.cross_mod_relocs += 1;
                                    addr
                                } else {
                                    (m.game_base as i64).wrapping_add(r_addend) as u64
                                };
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
                            } else if let Some((st_name, st_info, st_shndx, st_val)) = m.sym_entry(sym_idx) {
                                let name_opt = m.sym_name(st_name);
                                if let Some(name) = name_opt {
                                    if !full && !exports.contains_key(name) {
                                        continue;
                                    }
                                    let export = match pass {
                                        Pass::All => exports.get(name).map(|&(addr, _)| addr),
                                        // Preserve first-definition and global-over-weak precedence
                                        // even if the added module also defines this symbol.
                                        Pass::Added(_) => {
                                            *resolved_names.entry(name).or_insert_with(|| self.find_module_symbol(name))
                                        }
                                    };
                                    let wrapper = self.wrappers.get(name);
                                    let binding = bind(
                                        self.shims.get(name).copied(),
                                        wrapper.map(|&(w, _)| w),
                                        export,
                                        st_shndx == 0,
                                    );
                                    let (sym_addr, is_shim) = match binding {
                                        Binding::Shim(addr) => (Some(addr), true),
                                        Binding::Wrapper { wrapper: w, original } => {
                                            if let Some(&(_, slot)) = wrapper {
                                                slot.store(original, Ordering::Release);
                                            }
                                            (Some(w), true)
                                        }
                                        Binding::Export(addr) => (addr, false),
                                    };
                                    if let Some(addr) = sym_addr {
                                        Some((addr, is_shim))
                                    } else if st_shndx != 0 && st_val != 0 {
                                        Some((m.game_base + st_val as usize, false))
                                    } else if (st_info >> 4) == STB_WEAK {
                                        Some((0, false))
                                    } else {
                                        if full {
                                            report.unresolved_count += 1;
                                        }
                                        if full && report.unresolved_sample.len() < 16 {
                                            report.unresolved_sample.push(format!("{}:{}", m.name, name));
                                        }
                                        if is_optional_import_symbol(name) {
                                            Some((optional_import_noop_stub as *const () as usize, false))
                                        } else {
                                            None
                                        }
                                    }
                                } else {
                                    None
                                }
                            } else {
                                None
                            };

                            let resolved = match bind_to {
                                None => resolved,
                                Some((lo, hi)) => resolved.filter(|&(a, shim)| !shim && a >= lo && a < hi),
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
                            if full {
                                report.tls_relocs += 1;
                            }
                        }
                        _ => {}
                    }
                    if report.relocs_applied >= next_tick {
                        on_progress(&m.name, mod_idx + 1, mod_total, report.relocs_applied);
                        while next_tick <= report.relocs_applied {
                            next_tick += 32_768;
                        }
                    }
                }
            }

            if full {
                if let Some(ref tbl) = m.cross_mod_table {
                    for (i, &hos_addr) in tbl.targets_hos_addr.iter().enumerate() {
                        if let Some(addr) = self.resolve_hos_addr(hos_addr) {
                            let off = tbl.table_voff + i * 8;
                            if off + 8 <= m.mem_span {
                                core::ptr::write_unaligned((m.game_base + off) as *mut u64, addr);
                            }
                        }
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
            fns.extend(m.collect_init_fns());
        }
        fns
    }

    /// Returns destructor addresses in teardown order (`main` -> `subsdk*` -> `sdk`, each `DT_FINI_ARRAY` reversed).
    pub fn collect_fini_arrays(&self) -> Vec<usize> {
        let mut order: Vec<&ElfModule> = Vec::with_capacity(self.modules.len());
        for m in &self.modules {
            if m.name.eq_ignore_ascii_case("main") {
                order.push(m);
            }
        }
        for m in self.modules.iter().rev() {
            if !m.is_sdk && !m.name.eq_ignore_ascii_case("main") {
                order.push(m);
            }
        }
        for m in &self.modules {
            if m.is_sdk {
                order.push(m);
            }
        }

        let mut fns = Vec::new();
        for m in order {
            fns.extend(m.collect_fini_fns());
        }
        fns
    }

    /// Patches direct internal calls inside an NRO0 buffer by overwriting matching `.text` function
    /// entry instructions with an AArch64 `B` branch to a 16-byte trampoline in the NRO0 header page
    /// (`start_slot_off..0x1000`), redirecting both GOT/PLT and direct intra-module `BL` calls before `ldrRoLoadNro`.
    ///
    /// # Safety
    /// Caller must ensure `nro_buf` holds a valid writable NRO0 image (`[0x1000..]` mapped as the flat ELF).
    pub unsafe fn patch_nro_inline_shims(
        &self,
        mod_name: &str,
        nro_buf: &mut [u8],
        ro_start: usize,
        start_slot_off: usize,
        fallback_abort_addr: usize,
    ) -> InlineHookReport {
        let mut report = InlineHookReport {
            patched_count: 0,
            skipped_count: 0,
            next_header_off: align_up(start_slot_off.max(0x200), 16),
            sample: Vec::new(),
        };
        if nro_buf.len() <= 0x1000 || ro_start > nro_buf.len() - 0x1000 {
            return report;
        }

        let game_base = nro_buf.as_ptr() as usize + 0x1000;
        let mem_span = nro_buf.len() - 0x1000;
        let Ok(m) = ElfModule::parse(mod_name, game_base, mem_span) else {
            return report;
        };

        let mut targets: BTreeMap<usize, (usize, String, bool)> = BTreeMap::new();
        for idx in 1..m.sym_count {
            let Some((st_name, st_info, st_shndx, st_value_u64)) = m.sym_entry(idx) else {
                continue;
            };
            let st_value = st_value_u64 as usize;
            if st_shndx == 0 || st_value == 0 || (st_value & 3) != 0 || st_value.saturating_add(4) > ro_start {
                continue;
            }
            let bind = st_info >> 4;
            let sym_type = st_info & 0xF;
            if (bind != STB_GLOBAL && bind != STB_WEAK) || (sym_type != 0 && sym_type != 2) {
                continue;
            }
            let Some(name) = m.sym_name(st_name) else {
                continue;
            };
            let (target_addr, is_exact) = if let Some(&addr) = self.shims.get(name) {
                (addr, true)
            } else if fallback_abort_addr != 0 && is_abort_or_fatal_symbol(name) {
                (fallback_abort_addr, false)
            } else {
                continue;
            };

            match targets.get(&st_value) {
                Some((_, _, prev_exact)) if *prev_exact || !is_exact => {}
                _ => {
                    targets.insert(st_value, (target_addr, String::from(name), is_exact));
                }
            }
        }
        drop(m);

        let mut slot_off = align_up(start_slot_off.max(0x200), 16);
        for (st_value, (target_addr, name, _)) in targets {
            let func_off = 0x1000usize + st_value;
            let delta = (slot_off as isize) - (func_off as isize);
            if slot_off + 16 > 0x1000 || (delta & 3) != 0 || !(-(1isize << 27)..(1isize << 27)).contains(&delta) {
                report.skipped_count += 1;
                continue;
            }

            wr32(nro_buf, slot_off, 0x5800_0050); // ldr x16, #8
            wr32(nro_buf, slot_off + 4, 0xD61F_0200); // br x16
            nro_buf[slot_off + 8..slot_off + 16].copy_from_slice(&(target_addr as u64).to_le_bytes());

            let b_insn = 0x1400_0000u32 | (((delta >> 2) as u32) & 0x03FF_FFFF);
            wr32(nro_buf, func_off, b_insn);

            slot_off += 16;
            report.patched_count += 1;
            if report.sample.len() < 8 {
                report.sample.push(name);
            }
        }
        report.next_header_off = slot_off;

        report
    }
}

fn find_hos_module(all_mods: &[HosModSpan], this_name: &str, hos_addr: u64) -> Option<u64> {
    for other in all_mods {
        if other.name != this_name && hos_addr >= other.hos_off && hos_addr < other.hos_off + other.hos_span {
            return Some(hos_addr);
        }
    }
    None
}

/// Scans `scan_ranges` in `nro_buf` for AArch64 `B`/`BL` instructions that cross module
/// boundaries under HOS contiguous placement (`all_mods`), rewriting them to 12-byte
/// `ADRP X16; LDR X16, [X16, #off]; BR X16` veneers backed by an appended `.bss` jump table.
pub fn patch_nro_cross_module_branches(
    nro_buf: &mut [u8],
    text_size_raw: usize,
    ro_start: usize,
    orig_bss_size: usize,
    hdr_start_off: usize,
    tail_reserved_bytes: usize,
    this_mod: &HosModSpan,
    all_mods: &[HosModSpan],
    scan_ranges: &[(usize, usize)],
) -> CrossModPatchReport {
    let mut report = CrossModPatchReport::default();
    if nro_buf.len() <= 0x1000 || this_mod.hos_span == 0 || scan_ranges.is_empty() {
        return report;
    }

    let max_text = text_size_raw.min(ro_start).min(nro_buf.len() - 0x1000) & !3usize;
    let ro_limit = 0x1000usize.saturating_add(ro_start).min(nro_buf.len());
    let mut hdr_cursor = align_up(hdr_start_off.max(0x80), 4);
    let text_limit_nro = 0x1000usize.saturating_add(max_text);
    let mut tail_cursor = align_up(text_limit_nro, 8).saturating_add(align_up(tail_reserved_bytes, 4));
    let nro_len = nro_buf.len();

    let mut veneer_by_target: BTreeMap<u64, usize> = BTreeMap::new();
    let mut targets_hos_addr: Vec<u64> = Vec::new();
    const BRANCH_REACH: isize = 0x0800_0000;

    for &(start, end) in scan_ranges {
        let s = start & !3usize;
        let e = align_up(end, 4).min(max_text);
        let mut flat_off = s;
        while flat_off + 4 <= e {
            let nro_off = 0x1000 + flat_off;
            let insn = rd32(nro_buf, nro_off);
            let op_mask = insn & 0xFC00_0000;
            if op_mask != 0x1400_0000 && op_mask != 0x9400_0000 {
                flat_off += 4;
                continue;
            }
            let imm26_u = insn & 0x03FF_FFFF;
            let imm26 = ((imm26_u << 6) as i32) >> 6;
            let tgt_flat = (flat_off as i64) + (imm26 as i64) * 4;
            if tgt_flat >= 0 && (tgt_flat as u64) < this_mod.hos_span {
                flat_off += 4;
                continue;
            }
            let hos_target = (this_mod.hos_off as i64) + tgt_flat;
            if hos_target < 0 || find_hos_module(all_mods, this_mod.name, hos_target as u64).is_none() {
                flat_off += 4;
                continue;
            }
            let hos_u64 = hos_target as u64;

            let veneer_nro_off = if let Some(&existing) = veneer_by_target.get(&hos_u64) {
                existing
            } else {
                let slot = if hdr_cursor + 12 <= 0x1000 {
                    let v = hdr_cursor;
                    hdr_cursor += 12;
                    Some(v)
                } else if tail_cursor + 12 <= ro_limit {
                    let v = tail_cursor;
                    tail_cursor += 12;
                    Some(v)
                } else {
                    None
                };
                let Some(v_off) = slot else {
                    report.skipped_sites += 1;
                    flat_off += 4;
                    continue;
                };
                let idx = targets_hos_addr.len();
                let slot_nro_off = nro_len + orig_bss_size + idx * 8;
                let page_delta = ((slot_nro_off & !0xFFF) as isize - (v_off & !0xFFF) as isize) >> 12;
                if page_delta < -(1 << 20) || page_delta >= (1 << 20) {
                    report.skipped_sites += 1;
                    flat_off += 4;
                    continue;
                }
                let u = (page_delta as u32) & 0x1F_FFFF;
                let adrp = 0x9000_0000u32 | ((u & 3) << 29) | (((u >> 2) & 0x7_FFFF) << 5) | 16;
                let page_off = ((slot_nro_off & 0xFFF) >> 3) as u32;
                let ldr = 0xF940_0000u32 | (page_off << 10) | (16 << 5) | 16;
                let br = 0xD61F_0200u32;
                wr32(nro_buf, v_off, adrp);
                wr32(nro_buf, v_off + 4, ldr);
                wr32(nro_buf, v_off + 8, br);

                targets_hos_addr.push(hos_u64);
                veneer_by_target.insert(hos_u64, v_off);
                report.veneers_emitted += 1;
                v_off
            };

            let delta = veneer_nro_off as isize - nro_off as isize;
            if (-BRANCH_REACH..BRANCH_REACH).contains(&delta) && (delta & 3) == 0 {
                let new_insn = (insn & 0x8000_0000) | 0x1400_0000 | (((delta >> 2) as u32) & 0x03FF_FFFF);
                wr32(nro_buf, nro_off, new_insn);
                report.sites_patched += 1;
            } else {
                report.skipped_sites += 1;
            }
            flat_off += 4;
        }
    }

    if !targets_hos_addr.is_empty() {
        report.extra_bss_bytes = align_up(targets_hos_addr.len() * 8, 0x1000);
        report.table = Some(CrossModTable { table_voff: (nro_len - 0x1000) + orig_bss_size, targets_hos_addr });
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrapper_binds_only_imports_of_an_exported_symbol() {
        // An import of another module's function: the wrapper, with the real function for it.
        assert_eq!(bind(None, Some(0x100), Some(0x900), true), Binding::Wrapper { wrapper: 0x100, original: 0x900 });
        // The defining module's own reference stays on the real function.
        assert_eq!(bind(None, Some(0x100), Some(0x900), false), Binding::Export(Some(0x900)));
        // No module exports it: nothing to wrap.
        assert_eq!(bind(None, Some(0x100), None, true), Binding::Export(None));
        // A shim wins over a wrapper.
        assert_eq!(bind(Some(0x50), Some(0x100), Some(0x900), true), Binding::Shim(0x50));
        assert_eq!(bind(None, None, Some(0x900), true), Binding::Export(Some(0x900)));
    }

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
        let dyn_entries =
            [(4i64, 0x600u64), (5, 0x400), (6, 0x500), (7, 0x700), (8, rela_sz as u64), (10, strsz as u64), (0, 0)];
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
        assert_eq!(rd64(&main, 0xA00), (main_base as u64) + 0x800);
        // Shim overrides sdk's MountRom symbol!
        assert_eq!(rd64(&main, 0xA08), 0xDEAD_BEEF_1234);
        // Original sdk symbol remains inspectable directly if shim wants to forward.
        assert_eq!(linker.find_module_symbol("_ZN2nn2fs8MountRomEPKcPvm"), Some(sdk_base + 0x900));
    }

    #[test]
    fn added_module_indexes_only_its_exports_and_can_import_from_earlier_modules() {
        let mut main = build_dyn_module_bytes("main_export", Some("late_export"));
        let mut ro = build_dyn_module_bytes("late_export", Some("main_export"));
        let mut linker = Linker::new();
        let a = main.as_mut_ptr() as usize;
        let b = ro.as_mut_ptr() as usize;
        linker.add_module(unsafe { ElfModule::parse("main", a, main.len()).unwrap() });
        linker.add_module(unsafe { ElfModule::parse("ro", b, ro.len()).unwrap() });
        assert_eq!(linker.build_export_index(Pass::Added(1)).len(), 1);
        let report = unsafe { linker.link_added_module(1) };
        assert_eq!(report.unresolved_count, 0);
        assert_eq!(rd64(&ro, 0xA08), a as u64 + 0x900);
        assert_eq!(rd64(&main, 0xA08), b as u64 + 0x900);
    }

    #[test]
    fn late_export_does_not_replace_an_earlier_strong_definition() {
        let mut main = build_dyn_module_bytes("first", Some("same"));
        let mut early = build_dyn_module_bytes("same", None);
        let mut late = build_dyn_module_bytes("same", None);
        let mut linker = Linker::new();
        for bytes in [&mut main, &mut early, &mut late] {
            linker.add_module(unsafe { ElfModule::parse("module", bytes.as_mut_ptr() as usize, bytes.len()).unwrap() });
        }
        main[0xA08..0xA10].copy_from_slice(&1234u64.to_le_bytes());
        unsafe { linker.link_added_module(2) };
        assert_eq!(rd64(&main, 0xA08), 1234);
    }

    #[test]
    fn a_module_added_later_does_not_relocate_the_earlier_modules_again() {
        // Run 2026-12-09-totk16: Tears of the Kingdom died at its first nn::ro::LoadModule, when the whole
        // link ran again and added the base a second time to every DT_RELR word of main.
        let mut main = build_dyn_module_bytes("nnMain", Some("porter_instance"));
        // DT_RELR at 0xC00: one address entry, the word at 0xB40 (holding offset 0x40).
        main[0xC00..0xC08].copy_from_slice(&0xB40u64.to_le_bytes());
        main[0xB40..0xB48].copy_from_slice(&0x40u64.to_le_bytes());
        let extra = [(36i64, 0xC00u64), (35, 8), (0, 0)];
        for (i, (t, v)) in extra.iter().enumerate() {
            let o = 0x120 + (6 + i) * 16;
            main[o..o + 8].copy_from_slice(&t.to_le_bytes());
            main[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
        }
        let main_base = main.as_mut_ptr() as usize;
        let mut linker = Linker::new();
        linker.add_module(unsafe { ElfModule::parse("main", main_base, main.len()).unwrap() });
        let boot = unsafe { linker.apply_relocations() };
        assert_eq!(boot.unresolved_count, 1, "porter_instance comes with the later module");
        assert_eq!(rd64(&main, 0xB40), main_base as u64 + 0x40);
        // The running game changes a relocated word.
        main[0xA00..0xA08].copy_from_slice(&0x1234u64.to_le_bytes());

        let mut ro = build_dyn_module_bytes("porter_instance", None);
        let ro_base = ro.as_mut_ptr() as usize;
        linker.add_module(unsafe { ElfModule::parse("nn_ro", ro_base, ro.len()).unwrap() });
        let report = unsafe { linker.link_added_module(1) };

        assert_eq!(rd64(&main, 0xB40), main_base as u64 + 0x40, "DT_RELR applied twice");
        assert_eq!(rd64(&main, 0xA00), 0x1234, "DT_RELA applied again");
        assert_eq!(rd64(&main, 0xA08), ro_base as u64 + 0x900, "main's import binds to the new module");
        assert_eq!(rd64(&ro, 0xA00), ro_base as u64 + 0x800, "the new module is relocated");
        assert_eq!(report.unresolved_count, 0);
    }

    #[test]
    fn collects_init_and_fini_arrays_in_expected_order() {
        let mut sdk = build_dyn_module_bytes("sdk_sym", None);
        let mut subsdk = build_dyn_module_bytes("subsdk_sym", None);
        let mut main = build_dyn_module_bytes("nnMain", None);

        let write_arrays = |buf: &mut [u8], init_val: u64, fini_a: u64, fini_b: u64| {
            // Put INIT_ARRAY at 0xB00 (8B), FINI_ARRAY at 0xB20 (16B)
            buf[0xB00..0xB08].copy_from_slice(&init_val.to_le_bytes());
            buf[0xB20..0xB28].copy_from_slice(&fini_a.to_le_bytes());
            buf[0xB28..0xB30].copy_from_slice(&fini_b.to_le_bytes());
            // Append DT_INIT_ARRAY (25), DT_INIT_ARRAYSZ (27), DT_FINI_ARRAY (26), DT_FINI_ARRAYSZ (28), DT_NULL (0)
            // Original dyn_entries in build_dyn_module_bytes uses 7 entries (indices 0..=6) at 0x120.
            let extra = [(25i64, 0xB00u64), (27, 8), (26, 0xB20), (28, 16), (0, 0)];
            for (i, (t, v)) in extra.iter().enumerate() {
                let o = 0x120 + (6 + i) * 16;
                buf[o..o + 8].copy_from_slice(&t.to_le_bytes());
                buf[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
            }
        };

        write_arrays(&mut sdk, 0x1001, 0x2001, 0x2002);
        write_arrays(&mut subsdk, 0x1002, 0x2003, 0x2004);
        write_arrays(&mut main, 0x1003, 0x2005, 0x2006);

        let sdk_mod = unsafe { ElfModule::parse("sdk", sdk.as_mut_ptr() as usize, sdk.len()).unwrap() };
        let sub_mod = unsafe { ElfModule::parse("subsdk0", subsdk.as_mut_ptr() as usize, subsdk.len()).unwrap() };
        let main_mod = unsafe { ElfModule::parse("main", main.as_mut_ptr() as usize, main.len()).unwrap() };

        let mut linker = Linker::new();
        // Add out-of-order to verify collect_* enforces sdk -> subsdk -> main (and reverse for fini)
        linker.add_module(main_mod);
        linker.add_module(sub_mod);
        linker.add_module(sdk_mod);

        assert_eq!(linker.collect_init_arrays(), alloc::vec![0x1001, 0x1002, 0x1003]);
        assert_eq!(linker.collect_fini_arrays(), alloc::vec![0x2006, 0x2005, 0x2004, 0x2003, 0x2002, 0x2001]);
    }

    #[test]
    fn test_collect_init_arrays_prefers_dt_init_over_array() {
        let mut sdk = build_dyn_module_bytes("sdk_sym", None);
        let mut main = build_dyn_module_bytes("nnMain", None);

        // sdk defines BOTH DT_INIT (tag=12 -> 0x60) and DT_INIT_ARRAY (tag=25/27 -> [0x1001]).
        sdk[0xB00..0xB08].copy_from_slice(&0x1001u64.to_le_bytes());
        let sdk_extra = [(12i64, 0x60u64), (25, 0xB00), (27, 8), (0, 0)];
        for (i, (t, v)) in sdk_extra.iter().enumerate() {
            let o = 0x120 + (6 + i) * 16;
            sdk[o..o + 8].copy_from_slice(&t.to_le_bytes());
            sdk[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
        }

        // main defines only DT_INIT_ARRAY -> [0x2002].
        main[0xB00..0xB08].copy_from_slice(&0x2002u64.to_le_bytes());
        let main_extra = [(25i64, 0xB00u64), (27, 8), (0, 0)];
        for (i, (t, v)) in main_extra.iter().enumerate() {
            let o = 0x120 + (6 + i) * 16;
            main[o..o + 8].copy_from_slice(&t.to_le_bytes());
            main[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
        }

        let sdk_base = sdk.as_ptr() as usize;
        let sdk_mod = unsafe { ElfModule::parse("sdk", sdk_base, sdk.len()).unwrap() };
        let main_mod = unsafe { ElfModule::parse("main", main.as_ptr() as usize, main.len()).unwrap() };

        let mut linker = Linker::new();
        linker.add_module(main_mod);
        linker.add_module(sdk_mod);

        assert_eq!(linker.collect_init_arrays(), alloc::vec![sdk_base + 0x60, 0x2002]);
    }

    #[test]
    fn elf_module_collects_init_and_fini_fns_for_nro() {
        let mut nro = build_dyn_module_bytes("nro_sym", None);
        nro[0xB00..0xB08].copy_from_slice(&0x3001u64.to_le_bytes());
        nro[0xB08..0xB10].copy_from_slice(&0u64.to_le_bytes()); // skipped null
        nro[0xB10..0xB18].copy_from_slice(&u64::MAX.to_le_bytes()); // skipped sentinel
        nro[0xB18..0xB20].copy_from_slice(&0x3002u64.to_le_bytes());
        nro[0xB20..0xB28].copy_from_slice(&0x4001u64.to_le_bytes());
        nro[0xB28..0xB30].copy_from_slice(&0x4002u64.to_le_bytes());
        let extra = [(25i64, 0xB00u64), (27, 32), (26, 0xB20), (28, 16), (0, 0)];
        for (i, (t, v)) in extra.iter().enumerate() {
            let o = 0x120 + (6 + i) * 16;
            nro[o..o + 8].copy_from_slice(&t.to_le_bytes());
            nro[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
        }
        let m = unsafe { ElfModule::parse("nn_ro", nro.as_mut_ptr() as usize, nro.len()).unwrap() };
        assert_eq!(m.collect_init_fns(), alloc::vec![0x3001, 0x3002]);
        assert_eq!(m.collect_fini_fns(), alloc::vec![0x4002, 0x4001]);
    }

    #[test]
    fn elf_module_collect_fini_fns_prefers_dt_fini_over_array() {
        let mut with_fini = build_dyn_module_bytes("nro_sym", None);
        with_fini[0xB20..0xB28].copy_from_slice(&0x4001u64.to_le_bytes());
        with_fini[0xB28..0xB30].copy_from_slice(&0x4002u64.to_le_bytes());
        let extra = [(13i64, 0x200u64), (26, 0xB20), (28, 16), (0, 0)];
        for (i, (t, v)) in extra.iter().enumerate() {
            let o = 0x120 + (6 + i) * 16;
            with_fini[o..o + 8].copy_from_slice(&t.to_le_bytes());
            with_fini[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
        }
        let base = with_fini.as_ptr() as usize;
        let m = unsafe { ElfModule::parse("nn_ro", base, with_fini.len()).unwrap() };
        assert_eq!(m.collect_fini_fns(), alloc::vec![base + 0x200]);

        let mut array_only = build_dyn_module_bytes("nro_sym", None);
        array_only[0xB20..0xB28].copy_from_slice(&0x4001u64.to_le_bytes());
        array_only[0xB28..0xB30].copy_from_slice(&0x4002u64.to_le_bytes());
        let extra_arr = [(26i64, 0xB20u64), (28, 16), (0, 0)];
        for (i, (t, v)) in extra_arr.iter().enumerate() {
            let o = 0x120 + (6 + i) * 16;
            array_only[o..o + 8].copy_from_slice(&t.to_le_bytes());
            array_only[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
        }
        let m_arr = unsafe { ElfModule::parse("nn_ro", array_only.as_ptr() as usize, array_only.len()).unwrap() };
        assert_eq!(m_arr.collect_fini_fns(), alloc::vec![0x4002, 0x4001]);
    }

    #[test]
    fn test_patch_nro_inline_shims() {
        let mut nro = alloc::vec![0u8; 0x3000];
        let elf = &mut nro[0x1000..];
        wr32(elf, 4, 0x100);
        elf[0x100..0x104].copy_from_slice(b"MOD0");
        wr32(elf, 0x104, 0x20); // PT_DYNAMIC at 0x120

        let s_exact = "_ZN2nn3aoc10InitializeEv";
        let s_alias = "_ZN2nn3aoc15InitializeAliasEv";
        let s_abort = "_ZN2nn4diag6detail9AbortImplENS_6ResultE";

        let mut str_pos = 0x401usize;
        let off_exact = (str_pos - 0x400) as u32;
        elf[str_pos..str_pos + s_exact.len()].copy_from_slice(s_exact.as_bytes());
        str_pos += s_exact.len() + 1;
        let off_alias = (str_pos - 0x400) as u32;
        elf[str_pos..str_pos + s_alias.len()].copy_from_slice(s_alias.as_bytes());
        str_pos += s_alias.len() + 1;
        let off_abort = (str_pos - 0x400) as u32;
        elf[str_pos..str_pos + s_abort.len()].copy_from_slice(s_abort.as_bytes());
        str_pos += s_abort.len() + 1;
        let strsz = str_pos - 0x400;

        let write_sym = |b: &mut [u8], idx: usize, name_off: u32, info: u8, shndx: u16, val: u64| {
            let o = 0x500 + idx * 24;
            wr32(b, o, name_off);
            b[o + 4] = info;
            b[o + 6..o + 8].copy_from_slice(&shndx.to_le_bytes());
            b[o + 8..o + 16].copy_from_slice(&val.to_le_bytes());
        };
        // Exact shim at 0x900, alias at same offset 0x900, unregistered abort at 0x920
        write_sym(elf, 1, off_exact, (STB_GLOBAL << 4) | 2, 1, 0x900);
        write_sym(elf, 2, off_alias, (STB_WEAK << 4) | 2, 1, 0x900);
        write_sym(elf, 3, off_abort, (STB_GLOBAL << 4) | 2, 1, 0x920);

        // DT_HASH: nbuckets=1, nchains=4, bucket[0]=1, chain[1]=2, chain[2]=3, chain[3]=0
        wr32(elf, 0x600, 1);
        wr32(elf, 0x604, 4);
        wr32(elf, 0x608, 1);
        wr32(elf, 0x610, 2);
        wr32(elf, 0x614, 3);

        let dyn_entries = [(4i64, 0x600u64), (5, 0x400), (6, 0x500), (10, strsz as u64), (0, 0)];
        for (i, (t, v)) in dyn_entries.iter().enumerate() {
            let o = 0x120 + i * 16;
            elf[o..o + 8].copy_from_slice(&t.to_le_bytes());
            elf[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
        }

        let mut linker = Linker::new();
        let exact_target = 0x1122_3344_5566_7788usize;
        let abort_target = 0xAABB_CCDD_EEFF_0011usize;
        linker.register_shim(s_exact, exact_target);

        let report = unsafe { linker.patch_nro_inline_shims("sdk", &mut nro, 0x1000, 0x200, abort_target) };
        assert_eq!(report.patched_count, 2);
        assert_eq!(report.skipped_count, 0);

        let decode_branch = |func_off: usize| -> isize {
            let insn = rd32(&nro, func_off);
            assert_eq!(insn & 0xFC00_0000, 0x1400_0000);
            let imm26 = ((insn & 0x03FF_FFFF) as i32) << 6 >> 6;
            func_off as isize + ((imm26 as isize) << 2)
        };

        assert_eq!(decode_branch(0x1900), 0x200);
        assert_eq!(rd32(&nro, 0x200), 0x5800_0050);
        assert_eq!(rd32(&nro, 0x204), 0xD61F_0200);
        assert_eq!(rd64(&nro, 0x208), exact_target as u64);

        assert_eq!(decode_branch(0x1920), 0x210);
        assert_eq!(rd32(&nro, 0x210), 0x5800_0050);
        assert_eq!(rd32(&nro, 0x214), 0xD61F_0200);
        assert_eq!(rd64(&nro, 0x218), abort_target as u64);
    }

    #[test]
    fn test_patch_nro_svc_thunks() {
        let mut nro = alloc::vec![0u8; 0x3000];
        // Write svc #0x21 at 0x1040, svc #0x36 (must NOT be patched) at 0x1048, svc #0x26 at 0x1050
        wr32(&mut nro, 0x1040, 0xD400_0001 | (0x21 << 5));
        wr32(&mut nro, 0x1048, 0xD400_0001 | (0x36 << 5));
        wr32(&mut nro, 0x1050, 0xD400_0001 | (0x26 << 5));

        let entry = 0x1234_5678_9ABC_DEF0usize;
        let rep = patch_nro_svc_thunks(&mut nro, 0x100, 0x1000, entry);
        assert_eq!(rep.patched_count, 2);
        assert_eq!(rep.far_count, 0);
        assert_eq!(rep.skipped_count, 0);
        // 0x80 + 2*24 + 8 = 0xB8 -> clamped to 0x200 minimum
        assert_eq!(rep.next_header_off, 0x200);

        // svc #0x36 remained untouched
        assert_eq!(rd32(&nro, 0x1048), 0xD400_0001 | (0x36 << 5));

        let decode_b = |pc: usize| -> isize {
            let insn = rd32(&nro, pc);
            assert_eq!(insn & 0xFC00_0000, 0x1400_0000);
            let imm26 = ((insn & 0x03FF_FFFF) as i32) << 6 >> 6;
            pc as isize + ((imm26 as isize) << 2)
        };
        assert_eq!(decode_b(0x1040), 0x80);
        assert_eq!(decode_b(0x1050), 0x80 + 24);
        assert_eq!(rd32(&nro, 0x84), 0x5280_0010 | (0x21 << 5));
        assert_eq!(decode_b(0x80 + 20), 0x1044);
        assert_eq!(rd32(&nro, 0x80 + 24 + 4), 0x5280_0010 | (0x26 << 5));
        assert_eq!(decode_b(0x80 + 24 + 20), 0x1054);
        assert_eq!(rd64(&nro, 0x80 + 48), entry as u64);
    }

    #[test]
    fn test_apply_relocations_with_progress_matches_global_weak_shim() {
        let mut elf_sdk = alloc::vec![0u8; 0x1200];
        let mut elf_main = alloc::vec![0u8; 0x1200];

        // symtab at 0x400, strtab at 0x500: "\0foo\0bar\0shim_fn\0"
        let strs = b"\0foo\0bar\0shim_fn\0";
        elf_sdk[0x500..0x500 + strs.len()].copy_from_slice(strs);
        elf_main[0x500..0x500 + strs.len()].copy_from_slice(strs);

        let write_sym = |b: &mut [u8], idx: usize, name_off: u32, info: u8, shndx: u16, val: u64| {
            let o = 0x400 + idx * 24;
            wr32(b, o, name_off);
            b[o + 4] = info;
            b[o + 6..o + 8].copy_from_slice(&shndx.to_le_bytes());
            b[o + 8..o + 16].copy_from_slice(&val.to_le_bytes());
        };
        // sdk exports global `foo` (off 1) at 0x800 and weak `bar` (off 5) at 0x810
        write_sym(&mut elf_sdk, 1, 1, (STB_GLOBAL << 4) | 2, 1, 0x800);
        write_sym(&mut elf_sdk, 2, 5, (STB_WEAK << 4) | 2, 1, 0x810);

        // main imports `foo`, `bar`, `shim_fn` and exports global `bar` at 0x900
        write_sym(&mut elf_main, 1, 1, (STB_GLOBAL << 4) | 2, 0, 0);
        write_sym(&mut elf_main, 2, 5, (STB_GLOBAL << 4) | 2, 1, 0x900);
        write_sym(&mut elf_main, 3, 9, (STB_GLOBAL << 4) | 2, 0, 0);

        // RELA in main at 0x600: 3 ABS64 entries writing into 0xA00, 0xA08, 0xA10
        let write_rela = |b: &mut [u8], slot: usize, r_off: u64, sym: u32| {
            let o = 0x600 + slot * 24;
            b[o..o + 8].copy_from_slice(&r_off.to_le_bytes());
            let info = ((sym as u64) << 32) | (R_AARCH64_ABS64 as u64);
            b[o + 8..o + 16].copy_from_slice(&info.to_le_bytes());
        };
        write_rela(&mut elf_main, 0, 0xA00, 1);
        write_rela(&mut elf_main, 1, 0xA08, 2);
        write_rela(&mut elf_main, 2, 0xA10, 3);

        // MOD0 + DYNAMIC headers for both
        for b in [&mut elf_sdk, &mut elf_main] {
            wr32(b, 4, 0x20);
            b[0x20..0x24].copy_from_slice(b"MOD0");
            wr32(b, 0x24, 0xE0); // dyn at 0x100
            let dyn_entries: [(i64, u64); 6] =
                [(5, 0x500), (6, 0x400), (10, strs.len() as u64), (7, 0x600), (8, 0), (0, 0)];
            for (i, (t, v)) in dyn_entries.iter().enumerate() {
                let o = 0x100 + i * 16;
                b[o..o + 8].copy_from_slice(&t.to_le_bytes());
                b[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
            }
        }
        // fix dyn RELA count for sdk to 0 (dynamic array check above used pointer equality before borrow, make explicit)
        let o_sz = 0x100 + 4 * 16 + 8;
        elf_sdk[o_sz..o_sz + 8].copy_from_slice(&0u64.to_le_bytes());
        elf_main[o_sz..o_sz + 8].copy_from_slice(&72u64.to_le_bytes());

        let sdk_base = elf_sdk.as_ptr() as usize;
        let main_base = elf_main.as_ptr() as usize;
        let mut linker = Linker::new();
        linker.add_module(unsafe { ElfModule::parse("sdk", sdk_base, elf_sdk.len()) }.unwrap());
        linker.add_module(unsafe { ElfModule::parse("main", main_base, elf_main.len()) }.unwrap());
        linker.register_shim("shim_fn", 0xCAFE_BABE_0001);

        let mut seen = alloc::vec::Vec::new();
        let rep = unsafe {
            linker.apply_relocations_with_progress(&mut |nm, idx, tot, _done| {
                seen.push((alloc::string::String::from(nm), idx, tot));
            })
        };
        assert_eq!(rep.modules_linked, 2);
        assert_eq!(rep.relocs_applied, 3);
        assert_eq!(rep.shims_bound, 1);
        assert_eq!(rep.unresolved_count, 0);
        assert_eq!(seen.len(), 2);
        assert_eq!(rd64(&elf_main, 0xA00), (sdk_base + 0x800) as u64);
        assert_eq!(rd64(&elf_main, 0xA08), (main_base + 0x900) as u64); // global overrides weak
        assert_eq!(rd64(&elf_main, 0xA10), 0xCAFE_BABE_0001);
    }

    #[test]
    fn optional_import_symbols_match_prefixes_and_bind_to_noop_stub() {
        for sym in [
            "EOS_Initialize",
            "_ZN2nn4bcat10InitializeEv",
            "_ZN2nn7friends10InitializeEv",
            "_ZN2nn5prepo10PlayReport4SaveEv",
            "_ZN2nn3web17ShowWebPageReturnEv",
            "_ZN2nn4npns10InitializeEv",
            "_ZN2nn3pctl10InitializeEv",
            "_ZN2nn3ssl10InitializeEv",
        ] {
            assert!(is_optional_import_symbol(sym), "expected optional: {sym}");
        }
        assert!(!is_optional_import_symbol("_ZN2nn2fs8MountRomEPKcPvm"));
        assert!(!is_optional_import_symbol("required_missing_fn"));

        let mut elf_main = alloc::vec![0u8; 0x1200];
        let strs =
            b"\0EOS_Initialize\0_ZN2nn4bcat10InitializeEv\0_ZN2nn3ssl10InitializeEv\0EOS_Weak\0required_missing\0";
        elf_main[0x500..0x500 + strs.len()].copy_from_slice(strs);

        let off_eos = 1u32;
        let off_bcat = 16u32;
        let off_ssl = 42u32;
        let off_weak = 67u32;
        let off_req = 76u32;

        let write_sym = |b: &mut [u8], idx: usize, name_off: u32, info: u8| {
            let o = 0x400 + idx * 24;
            wr32(b, o, name_off);
            b[o + 4] = info;
        };
        write_sym(&mut elf_main, 1, off_eos, (STB_GLOBAL << 4) | 2);
        write_sym(&mut elf_main, 2, off_bcat, (STB_GLOBAL << 4) | 2);
        write_sym(&mut elf_main, 3, off_ssl, (STB_GLOBAL << 4) | 2);
        write_sym(&mut elf_main, 4, off_weak, (STB_WEAK << 4) | 2);
        write_sym(&mut elf_main, 5, off_req, (STB_GLOBAL << 4) | 2);

        let write_reloc = |b: &mut [u8], slot: usize, r_off: u64, sym: u32, r_type: u32| {
            let o = 0x600 + slot * 24;
            b[o..o + 8].copy_from_slice(&r_off.to_le_bytes());
            let info = ((sym as u64) << 32) | (r_type as u64);
            b[o + 8..o + 16].copy_from_slice(&info.to_le_bytes());
        };
        write_reloc(&mut elf_main, 0, 0xA00, 1, R_AARCH64_JUMP_SLOT);
        write_reloc(&mut elf_main, 1, 0xA08, 2, R_AARCH64_GLOB_DAT);
        write_reloc(&mut elf_main, 2, 0xA10, 3, R_AARCH64_ABS64);
        write_reloc(&mut elf_main, 3, 0xA18, 4, R_AARCH64_JUMP_SLOT);
        write_reloc(&mut elf_main, 4, 0xA20, 5, R_AARCH64_JUMP_SLOT);

        // Sentinel values to verify weak writes 0 and required stays untouched
        elf_main[0xA18..0xA20].copy_from_slice(&0x1111_2222_3333_4444u64.to_le_bytes());
        elf_main[0xA20..0xA28].copy_from_slice(&0x5555_6666_7777_8888u64.to_le_bytes());

        wr32(&mut elf_main, 4, 0x20);
        elf_main[0x20..0x24].copy_from_slice(b"MOD0");
        wr32(&mut elf_main, 0x24, 0xE0);
        let dyn_entries: [(i64, u64); 6] =
            [(5, 0x500), (6, 0x400), (10, strs.len() as u64), (7, 0x600), (8, 5 * 24), (0, 0)];
        for (i, (t, v)) in dyn_entries.iter().enumerate() {
            let o = 0x100 + i * 16;
            elf_main[o..o + 8].copy_from_slice(&t.to_le_bytes());
            elf_main[o + 8..o + 16].copy_from_slice(&v.to_le_bytes());
        }

        let main_base = elf_main.as_ptr() as usize;
        let mut linker = Linker::new();
        linker.add_module(unsafe { ElfModule::parse("main", main_base, elf_main.len()) }.unwrap());
        let rep = unsafe { linker.apply_relocations() };

        let stub_addr = optional_import_noop_stub as *const () as u64;
        assert_eq!(rd64(&elf_main, 0xA00), stub_addr);
        assert_eq!(rd64(&elf_main, 0xA08), stub_addr);
        assert_eq!(rd64(&elf_main, 0xA10), stub_addr);
        assert_eq!(rd64(&elf_main, 0xA18), 0); // STB_WEAK resolves to 0
        assert_eq!(rd64(&elf_main, 0xA20), 0x5555_6666_7777_8888); // required unresolved untouched
        assert_eq!(rep.unresolved_count, 4);
        assert_eq!(unsafe { optional_import_noop_stub() }, 0);
    }

    fn make_export_mod0(sym_name: &str, sym_val: u64) -> Vec<u8> {
        let mut elf = alloc::vec![0u8; 0x800];
        let mut strs = alloc::vec![0u8];
        let name_off = strs.len() as u32;
        strs.extend_from_slice(sym_name.as_bytes());
        strs.push(0);
        elf[0x500..0x500 + strs.len()].copy_from_slice(&strs);

        let o = 0x400 + 24;
        wr32(&mut elf, o, name_off);
        elf[o + 4] = (STB_GLOBAL << 4) | 2;
        elf[o + 6..o + 8].copy_from_slice(&1u16.to_le_bytes());
        elf[o + 8..o + 16].copy_from_slice(&sym_val.to_le_bytes());

        wr32(&mut elf, 4, 0x20);
        elf[0x20..0x24].copy_from_slice(b"MOD0");
        wr32(&mut elf, 0x24, 0xE0);
        let dyn_entries: [(i64, u64); 4] = [(5, 0x500), (6, 0x400), (10, strs.len() as u64), (0, 0)];
        for (i, (t, v)) in dyn_entries.iter().enumerate() {
            let d = 0x100 + i * 16;
            elf[d..d + 8].copy_from_slice(&t.to_le_bytes());
            elf[d + 8..d + 16].copy_from_slice(&v.to_le_bytes());
        }
        elf
    }

    #[test]
    fn remove_module_by_base_drops_unloaded_module_before_next_link() {
        let mut linker = Linker::new();
        let mod_a = Some(make_export_mod0("sym_alpha", 0x300));
        let mod_b = make_export_mod0("sym_beta", 0x340);
        let base_a = mod_a.as_ref().unwrap().as_ptr() as usize;
        let span_a = mod_a.as_ref().unwrap().len();

        linker.add_module(unsafe { ElfModule::parse("mod_a", base_a, span_a) }.unwrap());
        linker.add_module(unsafe { ElfModule::parse("mod_b", mod_b.as_ptr() as usize, mod_b.len()) }.unwrap());
        assert_eq!(linker.find_module_symbol("sym_alpha"), Some(base_a + 0x300));

        assert_eq!(linker.remove_module_by_base(base_a, span_a), 1);
        drop(mod_a);
        assert_eq!(linker.modules().len(), 1);
        assert_eq!(linker.find_module_symbol("sym_alpha"), None);
        assert!(linker.find_module_symbol("sym_beta").is_some());

        let mod_c = make_export_mod0("sym_gamma", 0x380);
        linker.add_module(unsafe { ElfModule::parse("mod_c", mod_c.as_ptr() as usize, mod_c.len()) }.unwrap());
        let rep = unsafe { linker.link_added_module(linker.modules().len() - 1) };
        assert_eq!(rep.modules_linked, 2);
    }

    #[test]
    fn cross_module_branch_veneers_preserve_link_and_deduplicate() {
        // Synthetic NRO0: header page (0x1000) + 1 page .text (0x1000) + 1 page .bss
        let mut nro = alloc::vec![0u8; 0x2000];
        let text_size_raw = 0x100;
        let ro_start = 0x1000;
        let orig_bss_size = 0x1000;

        // main: hos_off=0..0x2000; subsdk1: hos_off=0x2000..0x4000
        let all_mods = [
            HosModSpan { name: "main", hos_off: 0x0000, hos_span: 0x2000 },
            HosModSpan { name: "subsdk1", hos_off: 0x2000, hos_span: 0x2000 },
        ];

        // Inside subsdk1 at flat_off 0x10 (nro 0x1010): BL to target -0x1F00 (hos_off 0x100 in main)
        let bl_off = 0x1010usize;
        let delta1 = (-0x1F10isize) >> 2;
        wr32(&mut nro, bl_off, 0x9400_0000 | ((delta1 as u32) & 0x03FF_FFFF));
        // Duplicate call at flat_off 0x18 (nro 0x1018) to same hos_off 0x100 in main, using B instead of BL
        let b_off = 0x1018usize;
        let delta2 = (-0x1F18isize) >> 2;
        wr32(&mut nro, b_off, 0x1400_0000 | ((delta2 as u32) & 0x03FF_FFFF));
        // Intra-module call at flat_off 0x20 (nro 0x1020) to flat_off 0x40 (must stay untouched)
        wr32(&mut nro, 0x1020, 0x9400_0008);

        let rep = patch_nro_cross_module_branches(
            &mut nro,
            text_size_raw,
            ro_start,
            orig_bss_size,
            0x80,
            0,
            &all_mods[1],
            &all_mods,
            &[(0, text_size_raw)],
        );
        assert_eq!(rep.sites_patched, 2);
        assert_eq!(rep.veneers_emitted, 1);
        assert_eq!(rep.skipped_sites, 0);
        assert_eq!(rep.extra_bss_bytes, 0x1000);
        let tbl = rep.table.expect("cross mod table");
        assert_eq!(tbl.table_voff, 0x2000); // (nro_len 0x2000 - 0x1000) + orig_bss 0x1000
        assert_eq!(tbl.targets_hos_addr, vec![0x100]);

        // Both rewritten branches point to veneer at 0x80; BL preserves bit 31, B clears bit 31.
        assert_eq!(rd32(&nro, 0x1020), 0x9400_0008);
        let insn_bl = rd32(&nro, bl_off);
        let insn_b = rd32(&nro, b_off);
        assert_eq!(insn_bl & 0xFC00_0000, 0x9400_0000);
        assert_eq!(insn_b & 0xFC00_0000, 0x1400_0000);
        let disp_bl = (((insn_bl & 0x03FF_FFFF) << 6) as i32) >> 6;
        let disp_b = (((insn_b & 0x03FF_FFFF) << 6) as i32) >> 6;
        assert_eq!(bl_off as isize + (disp_bl as isize) * 4, 0x80);
        assert_eq!(b_off as isize + (disp_b as isize) * 4, 0x80);

        // Verify veneer at 0x80 encodes ADRP X16 (delta pages = 3 -> slot_nro_off 0x3000), LDR X16,[X16,#0], BR X16
        assert_eq!(rd32(&nro, 0x80), 0x9000_0000 | (3 << 29) | 16);
        assert_eq!(rd32(&nro, 0x84), 0xF940_0000 | (16 << 5) | 16);
        assert_eq!(rd32(&nro, 0x88), 0xD61F_0200);
    }

    #[test]
    fn cross_module_relative_relocs_and_jump_table_resolve_across_gap() {
        // Place mod_a and mod_b with a non-contiguous gap on host heap, with HOS layout mod_a[0..0x1000] mod_b[0x1000..0x2000]
        let mut mem_a = alloc::vec![0u8; 0x1000];
        wr32(&mut mem_a, 4, 0x20);
        mem_a[0x20..0x24].copy_from_slice(b"MOD0");
        wr32(&mut mem_a, 0x24, 0xE0);
        for (i, (t, v)) in [(0i64, 0u64)].iter().enumerate() {
            let d = 0x100 + i * 16;
            mem_a[d..d + 8].copy_from_slice(&t.to_le_bytes());
            mem_a[d + 8..d + 16].copy_from_slice(&v.to_le_bytes());
        }

        let mut mem_b = alloc::vec![0u8; 0x2000];
        wr32(&mut mem_b, 4, 0x20);
        mem_b[0x20..0x24].copy_from_slice(b"MOD0");
        wr32(&mut mem_b, 0x24, 0xE0);
        // RELA at 0x200 with 2 entries (48B):
        // [0] off=0x400, R_AARCH64_RELATIVE (1027), addend=-0x300 (points to mod_a + 0xD00)
        // [1] off=0x408, R_AARCH64_RELATIVE (1027), addend=0x1000 (_end == hos_span -> stays in mod_b!)
        let rela_entries: [(u64, u64, i64); 2] = [(0x400, 1027, -0x300), (0x408, 1027, 0x1000)];
        for (i, (ro, ri, ra)) in rela_entries.iter().enumerate() {
            let p = 0x200 + i * 24;
            mem_b[p..p + 8].copy_from_slice(&ro.to_le_bytes());
            mem_b[p + 8..p + 16].copy_from_slice(&ri.to_le_bytes());
            mem_b[p + 16..p + 24].copy_from_slice(&ra.to_le_bytes());
        }
        for (i, (t, v)) in [(7i64, 0x200u64), (8i64, 48u64), (9i64, 24u64), (0i64, 0u64)].iter().enumerate() {
            let d = 0x100 + i * 16;
            mem_b[d..d + 8].copy_from_slice(&t.to_le_bytes());
            mem_b[d + 8..d + 16].copy_from_slice(&v.to_le_bytes());
        }

        let base_a = mem_a.as_ptr() as usize;
        let base_b = mem_b.as_ptr() as usize;
        let mut ma = unsafe { ElfModule::parse("main", base_a, 0x1000) }.unwrap();
        ma.hos_off = 0;
        ma.hos_span = 0x1000;
        let mut mb = unsafe { ElfModule::parse("subsdk1", base_b, 0x2000) }.unwrap();
        mb.hos_off = 0x1000;
        mb.hos_span = 0x1000;
        mb.cross_mod_table = Some(CrossModTable { table_voff: 0x1000, targets_hos_addr: vec![0x240] });

        let mut linker = Linker::new();
        linker.add_module(ma);
        linker.add_module(mb);
        let rep = unsafe { linker.apply_relocations() };
        assert_eq!(rep.cross_mod_relocs, 1);
        assert_eq!(rd64(&mem_b, 0x400), base_a as u64 + 0xD00);
        assert_eq!(rd64(&mem_b, 0x408), base_b as u64 + 0x1000);
        assert_eq!(rd64(&mem_b, 0x1000), base_a as u64 + 0x240);
    }
}
