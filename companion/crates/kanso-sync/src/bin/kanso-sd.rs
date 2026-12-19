//! `kanso-sd`: move files between the Mac and the Switch 2 over Kanso's USB MTP server.
//!
//! ```text
//! kanso-sd ls   <sd-dir>
//! kanso-sd pull <sd-file> [local-file]
//! kanso-sd push <local-file> <sd-file>
//! kanso-sd rm   <sd-file>
//! kanso-sd rmdir <sd-dir>   delete a folder with all that is in it
//! kanso-sd wait [--timeout <s>] [--gone]
//! kanso-sd launch <game-dir> [--timeout <s>]
//! kanso-sd titles
//! ```

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use kanso_sync::storage::{StorageBackend, UsbMtpBackend};
use kanso_sync::testrun::{self, WaitEnd};

const USAGE: &str = "usage:\n  kanso-sd df\n  kanso-sd ls   <sd-dir>\n  kanso-sd pull <sd-file> [local-file]\n  kanso-sd push <local-file> <sd-file>\n  kanso-sd verify <local-file> <sd-file>\n  kanso-sd range  <sd-file> <offset> <len>\n  kanso-sd size   <sd-file>\n  kanso-sd rm   <sd-file>\n  kanso-sd rmdir <sd-dir>   delete a folder with all that is in it\n  kanso-sd wait [--timeout <s>] [--gone]   wait until the menu serves MTP (or, with --gone, until it does not); default 60 s\n  kanso-sd launch <game-dir> [--timeout <s>]   start a game folder (e.g. /games/<name>) from the menu; waits until MTP is gone, default 30 s\n  kanso-sd titles   list game folders under /games and /kanso/games: <title id> <dir>";

/// Takes `--timeout <s>` (and `--gone` when `allow_gone`) out of `args`; returns the other
/// arguments, the timeout and whether `--gone` was given.
fn wait_flags(args: &[String], default_secs: u64, allow_gone: bool) -> Result<(Vec<String>, Duration, bool), String> {
    let (mut rest, mut secs, mut gone) = (Vec::new(), default_secs, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--timeout" => {
                let v = it.next().ok_or("--timeout needs a number of seconds")?;
                secs = parse_num(v)?;
            }
            "--gone" if allow_gone => gone = true,
            _ if a.starts_with("--") => return Err(format!("unknown option {a}\n{USAGE}")),
            _ => rest.push(a.clone()),
        }
    }
    Ok((rest, Duration::from_secs(secs), gone))
}

fn wait_error(what: &str, end: WaitEnd, limit: Duration) -> String {
    match end {
        WaitEnd::Timeout => format!("{what} within {} s", limit.as_secs()),
        WaitEnd::Interrupted => String::from("interrupted"),
    }
}

fn run(args: &[String]) -> Result<(), String> {
    let (cmd, rest) = args.split_first().ok_or(USAGE)?;
    let never = || false;
    // `wait` must not open a session first: the device may be away.
    if cmd == "wait" {
        let (extra, limit, gone) = wait_flags(rest, 60, true)?;
        if !extra.is_empty() {
            return Err(USAGE.to_string());
        }
        return if gone {
            testrun::wait_until_gone(limit, &never)
                .map(|()| println!("gone"))
                .map_err(|e| wait_error("the Switch 2 still serves MTP", e, limit))
        } else {
            testrun::wait_for_device(limit, &never)
                .map(|mtp| {
                    drop(mtp);
                    println!("ready");
                })
                .map_err(|e| wait_error("the Switch 2 did not serve MTP", e, limit))
        };
    }
    let launch_args = if cmd == "launch" {
        let (extra, limit, _) = wait_flags(rest, 30, false)?;
        let [dir] = extra.as_slice() else {
            return Err(USAGE.to_string());
        };
        // Check the line before the device is touched.
        testrun::autolaunch_line_for(dir)?;
        Some((dir.clone(), limit))
    } else {
        None
    };
    let mut mtp = UsbMtpBackend::open()?;
    if let Some((dir, limit)) = launch_args {
        let dir = testrun::push_autolaunch(&mut mtp, &dir)?;
        // Close the session: the menu should see an idle MTP server when it reads the file.
        drop(mtp);
        eprintln!("wrote {} for {dir}; waiting for the game to start", testrun::AUTOLAUNCH_PATH);
        return match testrun::wait_until_gone(limit, &never) {
            Ok(()) => {
                println!("launched {dir}");
                Ok(())
            }
            Err(e) => Err(format!(
                "{}; {} may still be on the SD card",
                wait_error("the menu did not start the game", e, limit),
                testrun::AUTOLAUNCH_PATH
            )),
        };
    }
    match (cmd.as_str(), rest) {
        ("df", []) => {
            let (total, free) = mtp.storage_info()?;
            let used = total.saturating_sub(free);
            const GIB: f64 = (1024 * 1024 * 1024) as f64;
            println!(
                "total={} ({:.2} GiB) used={} ({:.2} GiB) free={} ({:.2} GiB)",
                total,
                total as f64 / GIB,
                used,
                used as f64 / GIB,
                free,
                free as f64 / GIB
            );
            Ok(())
        }
        ("titles", []) => {
            for t in testrun::list_titles(&mut mtp) {
                println!("{} {}", testrun::format_title_id(t.title_id), t.dir);
            }
            Ok(())
        }
        ("rm", [path]) => {
            if mtp.remove_file(path)? {
                println!("removed {path}");
            } else {
                println!("not found: {path}");
            }
            Ok(())
        }
        ("rmdir", [path]) => {
            if mtp.remove_dir_all(path)? {
                println!("removed {path} and all in it");
            } else {
                println!("not found: {path}");
            }
            Ok(())
        }
        ("ls", [dir]) => {
            let mut entries = mtp.list_dir(dir)?;
            entries.sort_by(|a, b| a.name.cmp(&b.name));
            for e in entries {
                if e.is_dir {
                    println!("{:>12}  {}/", "-", e.name);
                } else {
                    println!("{:>12}  {}", e.size, e.name);
                }
            }
            Ok(())
        }
        ("pull", [src, rest @ ..]) if rest.len() <= 1 => {
            let dst = match rest.first() {
                Some(d) => PathBuf::from(d),
                None => PathBuf::from(
                    Path::new(src.trim_start_matches("sdmc:")).file_name().ok_or("source has no file name")?,
                ),
            };
            let data = mtp.read_file(src)?;
            std::fs::write(&dst, &data).map_err(|e| format!("writing {}: {e}", dst.display()))?;
            eprintln!("{src} -> {} ({} bytes)", dst.display(), data.len());
            Ok(())
        }
        ("push", [src, dst]) => {
            let mut f = File::open(src).map_err(|e| format!("opening {src}: {e}"))?;
            let size = f.metadata().map_err(|e| format!("stat {src}: {e}"))?.len();
            if let Some((parent, _)) = dst.rsplit_once('/')
                && !parent.is_empty()
                && parent != "sdmc:"
            {
                mtp.mkdir_all(parent)?;
            }
            mtp.write_file_from_reader(dst, size, &mut f, &mut |_, _| {})?;
            eprintln!("{src} -> {dst} ({size} bytes)");
            Ok(())
        }
        ("range", [sd, off, len]) => {
            use std::io::Write;
            let off: u64 = parse_num(off)?;
            let len: usize = parse_num(len)? as usize;
            let data = mtp.read_range(sd, off, len)?;
            std::io::stdout().write_all(&data).map_err(|e| e.to_string())
        }
        ("size", [sd]) => {
            // The MTP object size field saturates at 4 GiB, so find the real end with one-byte reads.
            let (mut lo, mut hi) = (0u64, 1u64 << 40);
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if mtp.read_range(sd, mid, 1)?.is_empty() {
                    hi = mid;
                } else {
                    lo = mid + 1;
                }
            }
            println!("{lo}");
            Ok(())
        }
        ("verify", [local, sd]) => verify(&mut mtp, Path::new(local), sd),
        _ => Err(USAGE.to_string()),
    }
}

fn parse_num(s: &str) -> Result<u64, String> {
    match s.strip_prefix("0x") {
        Some(h) => u64::from_str_radix(h, 16),
        None => s.parse(),
    }
    .map_err(|e| format!("bad number {s}: {e}"))
}

/// Compares 64 KiB samples of `local` and `sd` at spread offsets, the last bytes and the byte past the end
/// included, so a copy cut at 4 GiB or short by a block shows up without reading the whole file.
fn verify(mtp: &mut UsbMtpBackend, local: &Path, sd: &str) -> Result<(), String> {
    use std::io::{Read, Seek, SeekFrom};
    const CHUNK: u64 = 64 * 1024;
    let mut f = File::open(local).map_err(|e| format!("opening {}: {e}", local.display()))?;
    let len = f.metadata().map_err(|e| e.to_string())?.len();
    let mut offsets: Vec<u64> = (0..16).map(|i| len / 16 * i).collect();
    offsets.extend([0xFFFF_0000, 0x1_0000_0000, len.saturating_sub(CHUNK)]);
    offsets.retain(|&o| o < len);
    offsets.sort_unstable();
    offsets.dedup();
    let mut bad = 0;
    for off in offsets {
        let n = CHUNK.min(len - off) as usize;
        let mut want = vec![0u8; n];
        f.seek(SeekFrom::Start(off)).map_err(|e| e.to_string())?;
        f.read_exact(&mut want).map_err(|e| e.to_string())?;
        let got = mtp.read_range(sd, off, n)?;
        if got != want {
            bad += 1;
            println!("MISMATCH at {off:#x}: got {} bytes", got.len());
        }
    }
    let past = mtp.read_range(sd, len, 1).unwrap_or_default();
    if !past.is_empty() {
        bad += 1;
        println!("SD file is longer than {len} bytes");
    }
    if bad == 0 {
        println!("OK: samples match, length {len}");
        Ok(())
    } else {
        Err(format!("{bad} sample(s) differ"))
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("kanso-sd: {e}");
            ExitCode::FAILURE
        }
    }
}
