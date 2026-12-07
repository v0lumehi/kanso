use std::path::{Path, PathBuf};
use std::process::ExitCode;

use kanso_sync::covers::{libretro_repo_for, LIBRETRO_REPOS};
use kanso_sync::{
    run_cover_cli_pipeline, CoverQuery, CoverSyncOptions,
};

struct CliArgs {
    out: Option<PathBuf>,
    games: Vec<String>,
    platform: Option<String>,
    width: u32,
    height: u32,
    force: bool,
    sd: Option<PathBuf>,
    usb: bool,
    deploy_nro: bool,
    sgdb_key: Option<String>,
    no_online_search: bool,
    dry_run: bool,
    help: bool,
}

fn find_repo_root() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.to_path_buf());
        }
    }
    for start in candidates {
        let mut cur = Some(start.as_path());
        while let Some(dir) = cur {
            if dir.join("assets/cover_catalog.json").is_file() {
                return Some(dir.to_path_buf());
            }
            cur = dir.parent();
        }
    }
    let manifest_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..");
    if manifest_root.join("assets/cover_catalog.json").is_file() {
        return Some(manifest_root);
    }
    None
}

fn default_out_dir() -> PathBuf {
    match find_repo_root() {
        Some(root) => root.join("build").join("covers"),
        None => PathBuf::from("build").join("covers"),
    }
}

fn detect_kanso_nro() -> Option<PathBuf> {
    let mut candidates = vec![
        PathBuf::from("build/kanso.nro"),
        PathBuf::from("../build/kanso.nro"),
        PathBuf::from("../../build/kanso.nro"),
        PathBuf::from("../../../build/kanso.nro"),
    ];
    if let Some(root) = find_repo_root() {
        candidates.push(root.join("build/kanso.nro"));
    }
    candidates.into_iter().find(|p| p.is_file())
}

fn print_usage() {
    let platforms = LIBRETRO_REPOS
        .iter()
        .map(|(p, _)| *p)
        .collect::<Vec<_>>()
        .join(", ");
    println!(
        "\
kanso-sync-covers — Cross-platform cover downloader, normalizer, and Switch 2 deployer for Kanso

USAGE:
    kanso-sync-covers [OPTIONS] [GAMES...]

OPTIONS:
    --out <DIR>             Output cache directory (default: <repo>/build/covers)
    --games <GAME...>       Game titles, ROM filenames, or TitleIDs
    --platform <PLAT>       Optional platform hint ({platforms})
    --width <PX>            Target cover width in pixels (default: 1920)
    --height <PX>           Target cover height in pixels (default: 1080)
    --force                 Re-download and overwrite existing local covers
    --sd <MOUNT_PATH>       Scan <sd>/games & <sd>/roms and deploy to <sd>/kanso/covers/
    --usb                   Scan & upload via USB MTP (NS2xUSBDirect)
    --deploy-nro            Also deploy build/kanso.nro (+ sync /hbmenu.nro if default launcher)
    --sgdb-key <KEY>        SteamGridDB API v2 key (defaults to SGDB_API_KEY env var)
    --no-online-search      Disable online lookups for games missing from cover_catalog.json
    --dry-run               Resolve cover URLs without downloading, writing, or uploading
    -h, --help              Show this help message"
    );
}

fn take_value<'a>(
    flag: &str,
    inline: Option<&'a str>,
    iter: &mut std::iter::Peekable<std::vec::IntoIter<String>>,
) -> Result<String, String> {
    if let Some(val) = inline {
        return Ok(val.to_string());
    }
    iter.next()
        .ok_or_else(|| format!("Missing value for {flag}"))
}

fn parse_args(raw: Vec<String>) -> Result<CliArgs, String> {
    let mut args = CliArgs {
        out: None,
        games: Vec::new(),
        platform: None,
        width: 1920,
        height: 1080,
        force: false,
        sd: None,
        usb: false,
        deploy_nro: false,
        sgdb_key: std::env::var("SGDB_API_KEY")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        no_online_search: false,
        dry_run: false,
        help: false,
    };

    let mut iter = raw.into_iter().peekable();
    while let Some(arg) = iter.next() {
        if arg == "-h" || arg == "--help" {
            args.help = true;
            return Ok(args);
        }
        if arg == "--" {
            args.games.extend(iter);
            break;
        }
        if !arg.starts_with('-') {
            args.games.push(arg);
            continue;
        }

        let (flag, inline) = match arg.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (arg.as_str(), None),
        };

        match flag {
            "--out" => {
                args.out = Some(PathBuf::from(take_value(flag, inline, &mut iter)?));
            }
            "--sd" => {
                args.sd = Some(PathBuf::from(take_value(flag, inline, &mut iter)?));
            }
            "--platform" => {
                let p = take_value(flag, inline, &mut iter)?.to_ascii_lowercase();
                if !p.is_empty() && libretro_repo_for(&p).is_none() {
                    return Err(format!("Unsupported platform '{p}'"));
                }
                args.platform = (!p.is_empty()).then_some(p);
            }
            "--width" => {
                let v = take_value(flag, inline, &mut iter)?;
                args.width = v
                    .parse::<u32>()
                    .ok()
                    .filter(|&w| w > 0)
                    .ok_or_else(|| format!("Invalid --width value: {v}"))?;
            }
            "--height" => {
                let v = take_value(flag, inline, &mut iter)?;
                args.height = v
                    .parse::<u32>()
                    .ok()
                    .filter(|&h| h > 0)
                    .ok_or_else(|| format!("Invalid --height value: {v}"))?;
            }
            "--sgdb-key" => {
                let v = take_value(flag, inline, &mut iter)?;
                args.sgdb_key = (!v.trim().is_empty()).then(|| v.trim().to_string());
            }
            "--games" => {
                if let Some(v) = inline {
                    args.games.push(v.to_string());
                } else {
                    while let Some(next) = iter.peek() {
                        if next.starts_with('-') {
                            break;
                        }
                        if let Some(val) = iter.next() {
                            args.games.push(val);
                        }
                    }
                }
            }
            "--force" => args.force = true,
            "--usb" => args.usb = true,
            "--deploy-nro" => args.deploy_nro = true,
            "--no-online-search" => args.no_online_search = true,
            "--dry-run" => args.dry_run = true,
            other => return Err(format!("Unknown argument: {other}")),
        }
    }

    Ok(args)
}

fn run() -> Result<(), String> {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let parsed = parse_args(raw_args)?;
    if parsed.help {
        print_usage();
        return Ok(());
    }

    let nro_path = if parsed.deploy_nro && !parsed.dry_run {
        let found = detect_kanso_nro().ok_or_else(|| {
            String::from("build/kanso.nro not found (build it with ./scripts/build-switch2.sh)")
        })?;
        Some(found)
    } else {
        None
    };

    let queries: Vec<CoverQuery> = parsed
        .games
        .into_iter()
        .map(|query| CoverQuery {
            query,
            platform: parsed.platform.clone(),
        })
        .collect();

    let opts = CoverSyncOptions {
        width: parsed.width,
        height: parsed.height,
        force: parsed.force,
        online_search: !parsed.no_online_search,
        dry_run: parsed.dry_run,
        sgdb_key: parsed.sgdb_key,
        out_dir: Some(parsed.out.unwrap_or_else(default_out_dir)),
    };

    if queries.is_empty() && parsed.sd.is_none() && !parsed.usb {
        print_usage();
        return Ok(());
    }

    let report = run_cover_cli_pipeline(
        &queries,
        parsed.sd.as_deref(),
        parsed.usb,
        nro_path.as_deref(),
        &opts,
        |line| {
            if line.starts_with("WARN ") {
                eprintln!("{line}");
            } else {
                println!("{line}");
            }
        },
    )?;

    if !opts.dry_run && report.scanned == 0 && !parsed.deploy_nro {
        println!("No games found to sync.");
    }
    let _ = Path::new("");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("Error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_cli_flags_and_positional_queries() {
        let parsed = parse_args(vec![
            "--sd".into(),
            "/Volumes/SWITCHSD".into(),
            "--usb".into(),
            "--deploy-nro".into(),
            "--dry-run".into(),
            "--force".into(),
            "--sgdb-key".into(),
            "secret".into(),
            "--out".into(),
            "/tmp/out".into(),
            "--width".into(),
            "256".into(),
            "--height".into(),
            "256".into(),
            "--no-online-search".into(),
            "--platform".into(),
            "gba".into(),
            "--games".into(),
            "Pokemon Unbound".into(),
            "Metroid Zero Mission".into(),
        ])
        .unwrap();

        assert_eq!(parsed.sd, Some(PathBuf::from("/Volumes/SWITCHSD")));
        assert!(parsed.usb);
        assert!(parsed.deploy_nro);
        assert!(parsed.dry_run);
        assert!(parsed.force);
        assert_eq!(parsed.sgdb_key.as_deref(), Some("secret"));
        assert_eq!(parsed.out, Some(PathBuf::from("/tmp/out")));
        assert_eq!(parsed.width, 256);
        assert_eq!(parsed.height, 256);
        assert!(parsed.no_online_search);
        assert_eq!(parsed.platform.as_deref(), Some("gba"));
        assert_eq!(
            parsed.games,
            vec!["Pokemon Unbound", "Metroid Zero Mission"]
        );
    }
}
