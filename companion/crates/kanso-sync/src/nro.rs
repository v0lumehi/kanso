use std::path::Path;

use crate::storage::StorageBackend;

/// Title and display version decoded from an `.nro` executable's embedded `ASET` -> `NACP` block.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NroNacpInfo {
    pub title: Option<String>,
    pub version: Option<String>,
}

fn cstr_utf8(slice: &[u8]) -> Option<String> {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    let s = std::str::from_utf8(&slice[..end]).ok()?.trim();
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

/// Decodes title and display version from an NRO header + ASET/NACP section using bounded range reads.
pub fn read_nro_nacp_with<F>(mut read_at: F) -> Option<NroNacpInfo>
where
    F: FnMut(u64, usize) -> Option<Vec<u8>>,
{
    let hdr = read_at(0, 0x20)?;
    if hdr.len() < 0x20 || &hdr[0x10..0x14] != b"NRO0" {
        return None;
    }
    let nro_size = u32::from_le_bytes(hdr[0x18..0x1C].try_into().ok()?) as u64;
    if nro_size < 0x80 {
        return None;
    }
    let aset = read_at(nro_size, 0x38)?;
    if aset.len() < 0x28 || &aset[0..4] != b"ASET" {
        return None;
    }
    let nacp_off = u64::from_le_bytes(aset[0x18..0x20].try_into().ok()?);
    let nacp_size = u64::from_le_bytes(aset[0x20..0x28].try_into().ok()?);
    if nacp_size < 0x3080 {
        return None;
    }
    let abs_nacp = nro_size.checked_add(nacp_off)?;
    let title = read_at(abs_nacp, 0x200).and_then(|b| cstr_utf8(&b));
    let version = read_at(abs_nacp.checked_add(0x3060)?, 0x10).and_then(|b| cstr_utf8(&b));
    if title.is_none() && version.is_none() {
        return None;
    }
    Some(NroNacpInfo { title, version })
}

/// Reads embedded NACP metadata from a local `.nro` file on disk.
pub fn read_local_nro_nacp(path: &Path) -> Option<NroNacpInfo> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path).ok()?;
    read_nro_nacp_with(|offset, len| {
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut buf = vec![0u8; len];
        let mut filled = 0;
        while filled < len {
            match file.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return None,
            }
        }
        buf.truncate(filled);
        Some(buf)
    })
}

/// Reads embedded NACP metadata from an `.nro` already on the Switch / SD card.
pub fn read_sd_nro_nacp(backend: &mut dyn StorageBackend, sd_path: &str) -> Option<NroNacpInfo> {
    if !backend.exists(sd_path) {
        return None;
    }
    read_nro_nacp_with(|offset, len| backend.read_range(sd_path, offset, len).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classifier::{classify_path, TransferKind};
    use std::time::{SystemTime, UNIX_EPOCH};

    pub(crate) fn build_synthetic_nro(title: &str, version: &str) -> Vec<u8> {
        let nro_size: usize = 0x100;
        let nacp_rel_off: u64 = 0x38;
        let nacp_size: usize = 0x4000;
        let mut data = vec![0u8; nro_size + nacp_rel_off as usize + nacp_size];

        data[0x10..0x14].copy_from_slice(b"NRO0");
        data[0x18..0x1C].copy_from_slice(&(nro_size as u32).to_le_bytes());

        data[nro_size..nro_size + 4].copy_from_slice(b"ASET");
        data[nro_size + 0x18..nro_size + 0x20].copy_from_slice(&nacp_rel_off.to_le_bytes());
        data[nro_size + 0x20..nro_size + 0x28]
            .copy_from_slice(&(nacp_size as u64).to_le_bytes());

        let abs_nacp = nro_size + nacp_rel_off as usize;
        let t_bytes = title.as_bytes();
        data[abs_nacp..abs_nacp + t_bytes.len().min(0x1FF)]
            .copy_from_slice(&t_bytes[..t_bytes.len().min(0x1FF)]);
        let v_bytes = version.as_bytes();
        data[abs_nacp + 0x3060..abs_nacp + 0x3060 + v_bytes.len().min(0x0F)]
            .copy_from_slice(&v_bytes[..v_bytes.len().min(0x0F)]);
        data
    }

    #[test]
    fn parses_local_nro_nacp_title_and_version_and_routes_to_switch_apps() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("kanso_nro_test_{nanos}"));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("my_homebrew.nro");
        std::fs::write(&path, build_synthetic_nro("Cool Homebrew App", "1.4.2")).unwrap();

        let info = read_local_nro_nacp(&path).unwrap();
        assert_eq!(info.title.as_deref(), Some("Cool Homebrew App"));
        assert_eq!(info.version.as_deref(), Some("1.4.2"));

        let item = classify_path(&path);
        assert_eq!(item.kind, TransferKind::HomebrewNro);
        assert_eq!(item.display_name, "Cool Homebrew App (v1.4.2)");
        assert_eq!(item.target_sd_path, "/switch/cool-homebrew-app/my_homebrew.nro");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
