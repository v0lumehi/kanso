//! A report of how much of the NVN API Kanso covers. Host tests only.
//!
//! Each name of the NVN list is put in one class:
//! - implemented: the function does real work;
//! - no-op: the function is registered, but its body does nothing;
//! - constant fake: the function is registered, but its body only returns a fixed value;
//! - missing: the name is not registered, so a game gets a stub from `coverage`.
//!
//! The registered names come from the real proc table. The no-op and constant classes come from the source text of
//! the modules that register them, read with `include_str!`, so they follow the code and not a hand-kept list.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use kanso_nvn::nvn_names;

const SOURCES: [&str; 4] =
    [include_str!("cmdbuf.rs"), include_str!("device.rs"), include_str!("nvx.rs"), include_str!("tex.rs")];

/// Registered names that are not in the NVN list, and why. Every other registered name must be in the list.
const NOT_IN_LIST: &[(&str, &str)] = &[
    (
        "nvnTextureGetStorageAlignment",
        "registered by Kanso for the SDK, but the shared NVN list has no entry for it",
    ),
    (
        "nvnSyncGetNvRmSyncNVX",
        "Switch 1 NvRm NVX extension used by nn::movie, not in the shared NVN list",
    ),
    (
        "nvnSyncInitializeFromNvRmSyncNVX",
        "Switch 1 NvRm NVX extension used by nn::movie, not in the shared NVN list",
    ),
    (
        "nvnTextureGetNvRmSurfaceNVX",
        "Switch 1 NvRm NVX extension used by nn::movie, not in the shared NVN list",
    ),
];

/// Object names of the NVN API, used to group a function name. A longer name is tried before a shorter one.
const OBJECTS: &[&str] = &[
    "MemoryPoolBuilder",
    "MemoryPool",
    "CommandBuffer",
    "TextureBuilder",
    "TexturePool",
    "TextureView",
    "Texture",
    "ProgramBuilder",
    "Program",
    "QueueBuilder",
    "Queue",
    "DeviceBuilder",
    "DeviceInfo",
    "Device",
    "SamplerBuilder",
    "SamplerPool",
    "Sampler",
    "WindowBuilder",
    "Window",
    "EventBuilder",
    "Event",
    "Sync",
    "BufferBuilder",
    "BufferRange",
    "Buffer",
    "BlendState",
    "ChannelMaskState",
    "ColorState",
    "DepthStencilState",
    "MultisampleState",
    "PolygonState",
    "VertexAttribState",
    "VertexStreamState",
    "DirtyTileMapParameters",
    "DlssNetworkBuilder",
    "DlssNetwork",
    "DlssParameters",
    "MessageBuffer",
];

/// The class of one name of the list.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Class {
    Implemented,
    NoOp,
    Constant,
    Missing,
}

/// The object a function belongs to, for example "CommandBuffer" for `nvnCommandBufferDrawArrays`. A function of no
/// object is "Global".
pub(super) fn object_of(name: &str) -> &'static str {
    let rest = name.strip_prefix("nvn").unwrap_or(name);
    for o in OBJECTS {
        if rest.starts_with(o) {
            return o;
        }
    }
    "Global"
}

/// The feature a missing function belongs to. The first group that matches wins.
pub(super) fn feature_group(name: &str) -> &'static str {
    let has = |parts: &[&str]| parts.iter().any(|p| name.contains(p));
    if has(&[
        "Dlss",
        "RayTracing",
        "AccelerationStructure",
        "Cooperative",
        "Callable",
        "TraceRecursion",
        "ShaderGroup",
        "Mesh",
        "Hdr",
        "ColorSpace",
        "DirtyTileMap",
        "AcquireTimeout",
        "PrimaryQueue",
        "CommandHandle",
    ]) {
        "Switch 2 only (DLSS, ray tracing, mesh shading, HDR, newer SDK)"
    } else if has(&["Deferred"]) {
        "deferred binds"
    } else if has(&[
        "Multisample",
        "SampleLocation",
        "SamplePosition",
        "SampleMask",
        "SampleShading",
        "Coverage",
        "Downsample",
    ]) {
        "MSAA"
    } else if has(&["Tessellation", "Patch"]) {
        "tessellation"
    } else if has(&["TransformFeedback", "Xfb"]) {
        "transform feedback"
    } else if has(&["Counter", "Timestamp", "Report", "Query", "ZCullStats"]) {
        "queries and counters"
    } else if has(&["Sync", "Event", "Fence", "Wait"]) {
        "sync and events"
    } else if has(&["Debug", "Label", "Marker"]) {
        "debug labels and markers"
    } else {
        "other"
    }
}

/// The `(name, function)` pairs of the registration tables in the sources: `("nvnName", function_name as ...)`.
fn registrations() -> BTreeMap<&'static str, &'static str> {
    let mut out = BTreeMap::new();
    for src in SOURCES {
        let mut at = 0;
        while let Some(p) = src[at..].find("\"nvn") {
            let start = at + p + 1;
            let Some(len) = src[start..].find('"') else {
                break;
            };
            let name = &src[start..start + len];
            at = start + len + 1;
            let after = src[at..].trim_start();
            let Some(after) = after.strip_prefix(',') else {
                continue;
            };
            let after = after.trim_start();
            let end = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(after.len());
            let ident = &after[..end];
            if !ident.is_empty() && after[end..].trim_start().starts_with("as ") {
                out.insert(name, ident);
            }
        }
    }
    out
}

/// The text between the braces of `fn ident(...)`, or `None` when the function is not in the sources.
fn body_of(ident: &str) -> Option<&'static str> {
    let key = format!("fn {ident}(");
    for src in SOURCES {
        let Some(p) = src.find(&key) else { continue };
        let open = p + src[p..].find('{')?;
        let mut depth = 0;
        for (i, c) in src[open..].char_indices() {
            match c {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(src[open + 1..open + i].trim());
                    }
                }
                _ => {}
            }
        }
    }
    None
}

/// The class of a registered function, from its source text.
fn class_of_function(ident: &str) -> Class {
    let Some(body) = body_of(ident) else {
        return Class::Implemented;
    };
    let constant = body.parse::<i64>().is_ok()
        || body == "true"
        || body == "false"
        || (body.starts_with("core::ptr::null") && !body.contains(';'));
    if body.is_empty() || ident.contains("Noop") {
        Class::NoOp
    } else if constant {
        Class::Constant
    } else {
        Class::Implemented
    }
}

/// The names in the proc table, as the loader builds it.
fn registered_names() -> Vec<&'static str> {
    super::ensure_proc_table();
    let g = super::PROC_TABLE.lock();
    g.as_ref().map(|m| m.keys().copied().collect()).unwrap_or_default()
}

/// Every name of the list with its class.
pub(super) fn classify() -> Vec<(&'static str, Class)> {
    let regs = registrations();
    let registered: std::collections::BTreeSet<&str> = registered_names().into_iter().collect();
    nvn_names::names()
        .map(|n| {
            let class = if !registered.contains(n) {
                Class::Missing
            } else {
                regs.get(n).map_or(Class::Implemented, |f| class_of_function(f))
            };
            (n, class)
        })
        .collect()
}

/// The report as Markdown.
pub(super) fn coverage_report() -> String {
    let rows = classify();
    let count = |c: Class| rows.iter().filter(|r| r.1 == c).count();
    let mut s = String::new();
    let _ = writeln!(s, "# NVN coverage\n");
    let _ = writeln!(s, "Names in the NVN list: {}\n", rows.len());
    let _ = writeln!(s, "| class | names |\n|---|---|");
    let _ = writeln!(s, "| implemented | {} |", count(Class::Implemented));
    let _ = writeln!(s, "| no-op | {} |", count(Class::NoOp));
    let _ = writeln!(s, "| constant fake | {} |", count(Class::Constant));
    let _ = writeln!(s, "| missing | {} |\n", count(Class::Missing));

    let mut by_object: BTreeMap<&str, [usize; 4]> = BTreeMap::new();
    for &(n, c) in &rows {
        by_object.entry(object_of(n)).or_default()[c as usize] += 1;
    }
    let _ = writeln!(s, "## By NVN object\n");
    let _ = writeln!(s, "| object | implemented | no-op | constant fake | missing |\n|---|---|---|---|---|");
    for (o, v) in &by_object {
        let _ = writeln!(s, "| {o} | {} | {} | {} | {} |", v[0], v[1], v[2], v[3]);
    }

    let mut by_feature: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &(n, c) in &rows {
        if c == Class::Missing {
            by_feature.entry(feature_group(n)).or_default().push(n);
        }
    }
    let _ = writeln!(s, "\n## Missing, by feature\n");
    for (g, names) in &by_feature {
        let _ = writeln!(s, "### {g} ({})\n", names.len());
        for n in names {
            let _ = writeln!(s, "- {n}");
        }
        s.push('\n');
    }
    for (title, class) in [("No-op", Class::NoOp), ("Constant fake", Class::Constant)] {
        let _ = writeln!(s, "## {title}\n");
        for &(n, c) in &rows {
            if c == class {
                let _ = writeln!(s, "- {n}");
            }
        }
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_names_are_in_the_list_except_the_allow_list() {
        for n in registered_names() {
            let allowed = NOT_IN_LIST.iter().any(|(a, _)| *a == n);
            assert_eq!(
                nvn_names::index_of(n).is_some(),
                !allowed,
                "{n}: registered names must be in the NVN list unless they are in NOT_IN_LIST"
            );
        }
    }

    #[test]
    fn the_allow_list_has_no_stale_entries() {
        let reg = registered_names();
        for (n, _) in NOT_IN_LIST {
            assert!(reg.contains(n), "{n} is no longer registered; remove it from NOT_IN_LIST");
            assert!(nvn_names::index_of(n).is_none(), "{n} is in the list now; remove it from NOT_IN_LIST");
        }
    }

    #[test]
    fn classification_finds_the_known_no_ops_and_fakes() {
        let rows = classify();
        let class = |n: &str| rows.iter().find(|r| r.0 == n).map(|r| r.1);
        assert_eq!(class("nvnCommandBufferBarrier"), Some(Class::NoOp));
        assert_eq!(class("nvnQueueFinalize"), Some(Class::NoOp));
        assert_eq!(class("nvnDeviceInstallDebugCallback"), Some(Class::NoOp));
        assert_eq!(class("nvnQueueGetTotalCommandMemoryUsed"), Some(Class::Constant));
        assert_eq!(class("nvnCommandBufferDrawArrays"), Some(Class::Implemented));
        assert_eq!(class("nvnDlssNetworkInitialize"), Some(Class::Missing));
    }

    #[test]
    fn every_name_has_an_object_and_missing_names_have_a_group() {
        for (n, c) in classify() {
            if n != "nvnSetExternalDebuggerEnabledNVX" {
                assert_ne!(object_of(n), "Global", "no object for {n}");
            }
            if c == Class::Missing {
                assert!(!feature_group(n).is_empty());
            }
        }
    }

    #[test]
    fn the_classes_add_up_to_the_list() {
        let rows = classify();
        assert_eq!(rows.len(), nvn_names::COUNT);
        assert!(rows.iter().any(|r| r.1 == Class::Missing));
    }

    /// Writes `build/nvn-coverage.md`. Run with `cargo test -p kanso-loader --lib write_coverage_report -- --ignored`.
    #[test]
    #[ignore]
    fn write_coverage_report() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../build");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("nvn-coverage.md"), coverage_report()).unwrap();
    }
}
