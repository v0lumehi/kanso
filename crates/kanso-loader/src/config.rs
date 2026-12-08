//! Game config (`/kanso/<tid>/game.cfg`) and `main.npdm` parser for `kanso-loader`.

use crate::nso::{rd32, rd64};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoaderGameConfig {
    /// Requested heap override in MiB (0 = auto-size from available RAM).
    pub memory_mb: u32,
    /// Enable verbose `loader.log` diagnostics (in `sdmc:/kanso/logs/<title id>/`).
    pub log_enabled: bool,
}

impl Default for LoaderGameConfig {
    fn default() -> Self {
        Self {
            memory_mb: 0,
            log_enabled: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NpdmInfo {
    pub title_id: u64,
    pub system_resource_size: u32,
    pub main_thread_stack_size: u32,
}

pub fn parse_game_cfg(text: &str) -> LoaderGameConfig {
    let mut cfg = LoaderGameConfig::default();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim();
        if key.eq_ignore_ascii_case("memory") {
            if let Ok(mb) = val.parse::<u32>() {
                cfg.memory_mb = mb;
            }
        } else if key.eq_ignore_ascii_case("log") {
            cfg.log_enabled = val != "0" && !val.eq_ignore_ascii_case("false");
        }
    }
    cfg
}

pub fn parse_npdm_info(npdm: &[u8]) -> Option<NpdmInfo> {
    if npdm.len() < 0x80 || &npdm[0..4] != b"META" {
        return None;
    }
    let system_resource_size = rd32(npdm, 0x14);
    let main_thread_stack_size = rd32(npdm, 0x1C);
    let aci_off = rd32(npdm, 0x70) as usize;
    let aci_sz = rd32(npdm, 0x74) as usize;
    let title_id = if aci_sz >= 0x18
        && aci_off <= npdm.len()
        && aci_sz <= npdm.len() - aci_off
        && &npdm[aci_off..aci_off + 4] == b"ACI0"
    {
        rd64(npdm, aci_off + 0x10)
    } else {
        0
    };
    Some(NpdmInfo {
        title_id,
        system_resource_size,
        main_thread_stack_size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nso::wr32;

    #[test]
    fn parses_game_cfg_and_npdm() {
        let cfg = parse_game_cfg("# comment\nmemory=8992\nlog=0\n");
        assert_eq!(cfg.memory_mb, 8992);
        assert!(!cfg.log_enabled);

        let mut npdm = alloc::vec![0u8; 0xA0];
        npdm[0..4].copy_from_slice(b"META");
        wr32(&mut npdm, 0x14, 0x200_0000);
        wr32(&mut npdm, 0x1C, 0x10_0000);
        wr32(&mut npdm, 0x70, 0x80);
        wr32(&mut npdm, 0x74, 0x20);
        npdm[0x80..0x84].copy_from_slice(b"ACI0");
        npdm[0x90..0x98].copy_from_slice(&0x0400a3a01ee4c000u64.to_le_bytes());

        let info = parse_npdm_info(&npdm).unwrap();
        assert_eq!(info.title_id, 0x0400a3a01ee4c000);
        assert_eq!(info.system_resource_size, 0x200_0000);
        assert_eq!(info.main_thread_stack_size, 0x10_0000);
    }
}
