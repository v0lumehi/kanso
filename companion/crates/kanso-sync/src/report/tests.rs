use super::*;
use crate::storage::SdCardBackend;

#[test]
fn sanitize_strips_personal_paths_keys_and_uid() {
    let raw = "path=/Users/alice/games/smg.nsp\n\
               win=C:\\Users\\bob\\Desktop\\prod.keys\n\
               lin=/home/charlie/Desktop/log.txt\n\
               keys=/Volumes/NX/prod.keys\n\
               kanso-loader starting tid=010099C022B96000 uid=9d4672f85113d89b100113e7151c956c aruid=0x1";
    let clean = sanitize_log_text(raw);
    assert!(!clean.contains("alice"));
    assert!(!clean.contains("bob"));
    assert!(!clean.contains("charlie"));
    assert!(!clean.contains("9d4672f85113d89b100113e7151c956c"));
    assert!(clean.contains("<USER>/games/smg.nsp"));
    assert!(clean.contains("<KEYS_PATH>"));
    assert!(clean.contains("uid=<REDACTED>"));
}

#[test]
fn percent_encode_and_tid_extraction_work() {
    assert_eq!(percent_encode("a b+c\n"), "a%20b%2Bc%0A");
    let log = "booting tid=0100535012974000\nnext tid=010099c022b96000";
    assert_eq!(
        extract_latest_title_id(log),
        Some(String::from("010099C022B96000"))
    );
}

#[test]
fn export_bundle_creates_zip_from_sd_backend() {
    let tmp = std::env::temp_dir().join("kanso_report_test_sd");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(tmp.join("kanso/010099C022B96000/switch2")).unwrap();
    std::fs::write(
        tmp.join("kanso/loader.log"),
        "tid=010099C022B96000 uid=9d4672f85113d89b100113e7151c956c\nAllocateMemoryBlock OOM\n",
    )
    .unwrap();
    std::fs::write(
        tmp.join("kanso/010099C022B96000/switch2/runtime.ini"),
        "fps_mode=60\n",
    )
    .unwrap();
    let out_dir = tmp.join("out");
    let mut sd = SdCardBackend::open(&tmp).unwrap();
    let bundle = collect_and_export_issue_report_to_dir(&mut sd, &out_dir, |_| {}).unwrap();
    assert!(bundle.zip_path.is_file());
    assert_eq!(bundle.title_id.as_deref(), Some("010099C022B96000"));
    assert!(
        bundle
            .included_files
            .iter()
            .any(|f| f == "kanso/loader.log")
    );
    assert!(bundle.issue_url.starts_with(GITHUB_NEW_ISSUE_URL));
    assert!(bundle.issue_url.len() <= body::MAX_URL_LEN);
    let _ = std::fs::remove_dir_all(&tmp);
}

// ---------------------------------------------------------------------------------------------
// game name, extra files, body

use std::collections::BTreeMap;
use std::io::Read;

const TID: &str = "0100ABCD12345000";

struct Fixture {
    root: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("kanso_report_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("kanso")).unwrap();
        Self { root }
    }

    fn write(&self, rel: &str, data: impl AsRef<[u8]>) {
        let p = self.root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, data).unwrap();
    }

    fn loader_log(&self) {
        self.write("kanso/loader.log", format!("tid={TID}\nstarting\n"));
    }

    fn game_folder(&self, folder: &str) {
        let mut npdm = vec![0u8; 0xC0];
        npdm[0..4].copy_from_slice(b"META");
        npdm[0x70..0x74].copy_from_slice(&0x80u32.to_le_bytes());
        npdm[0x74..0x78].copy_from_slice(&0x40u32.to_le_bytes());
        npdm[0x80..0x84].copy_from_slice(b"ACI0");
        npdm[0x90..0x98].copy_from_slice(&u64::from_str_radix(TID, 16).unwrap().to_le_bytes());
        self.write(&format!("games/{folder}/exefs/main.npdm"), npdm);
    }

    fn run(&self) -> (IssueReportBundle, BTreeMap<String, Vec<u8>>) {
        let mut sd = SdCardBackend::open(&self.root).unwrap();
        let out = self.root.join("out");
        let bundle = collect_and_export_issue_report_to_dir(&mut sd, &out, |_| {}).unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(&bundle.zip_path).unwrap()).unwrap();
        let mut files = BTreeMap::new();
        for i in 0..zip.len() {
            let mut f = zip.by_index(i).unwrap();
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            files.insert(f.name().to_owned(), data);
        }
        (bundle, files)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn text(files: &BTreeMap<String, Vec<u8>>, name: &str) -> String {
    String::from_utf8(
        files
            .get(name)
            .unwrap_or_else(|| panic!("{name} missing"))
            .clone(),
    )
    .unwrap()
}

fn url_part(url: &str, key: &str) -> String {
    let start = url.find(&format!("{key}=")).unwrap() + key.len() + 1;
    let raw = url[start..].split('&').next().unwrap();
    let bytes = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(&raw[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

#[test]
fn name_from_game_folder_goes_into_title_body_and_summary() {
    let fx = Fixture::new("name_folder");
    fx.loader_log();
    fx.game_folder("Super Test Game");
    let (b, files) = fx.run();
    assert_eq!(
        url_part(&b.issue_url, "title"),
        format!("[Bug] Super Test Game ({TID}): ")
    );
    let body = url_part(&b.issue_url, "body");
    assert!(body.contains("**Game:** Super Test Game"));
    assert!(body.contains(&format!("**Title ID:** `{TID}`")));
    let summary = text(&files, "summary.txt");
    assert!(summary.contains("Game: Super Test Game\n"));
    assert!(b.summary_line.contains("Super Test Game"));
}

#[test]
fn no_name_found_keeps_the_old_title() {
    let fx = Fixture::new("name_none");
    fx.loader_log();
    fx.game_folder("Other"); // no: a different title id below
    std::fs::remove_dir_all(fx.root.join("games")).unwrap();
    let (b, files) = fx.run();
    assert_eq!(url_part(&b.issue_url, "title"), format!("[Bug] {TID}: "));
    assert!(!text(&files, "summary.txt").contains("Game:"));
    assert!(url_part(&b.issue_url, "body").contains("**Game:** unknown"));
}

#[test]
fn folder_of_another_title_is_not_used() {
    let fx = Fixture::new("name_other");
    fx.loader_log();
    fx.write("kanso/loader.log", "tid=0100ABCD12345001\n");
    fx.game_folder("Wrong Game"); // its npdm says TID, the log says ...001
    let (b, _) = fx.run();
    assert_eq!(url_part(&b.issue_url, "title"), "[Bug] 0100ABCD12345001: ");
}

#[test]
fn installed_json_name_comes_before_the_folder() {
    let fx = Fixture::new("name_installed");
    fx.loader_log();
    fx.game_folder("Folder Name");
    fx.write(
        "kanso/installed.json",
        format!(r#"{{"packages":[{{"id":"kaihen","version":"1"}}],"games":[{{"title_id":"{TID}","name":"Json Name"}}]}}"#),
    );
    let (b, _) = fx.run();
    assert!(url_part(&b.issue_url, "title").starts_with("[Bug] Json Name ("));
}

#[test]
fn clean_game_name_removes_home_paths_and_junk() {
    assert_eq!(
        clean_name("/Users/alice/Zelda"),
        Some("<USER>/Zelda".into())
    );
    assert_eq!(clean_name("/home/charlie/x"), Some("<USER>/x".into()));
    assert_eq!(
        clean_name("C:\\Users\\bob\\Zelda"),
        Some("<USER>\\Zelda".into())
    );
    assert_eq!(clean_name("a`b\nc"), Some("a b c".into()));
    assert_eq!(clean_name("0100ABCD12345000"), None);
    assert_eq!(clean_name("   "), None);
    assert_eq!(clean_name("D:\\keys\\prod.keys"), None);
    assert_eq!(clean_name(&"x".repeat(200)).unwrap().chars().count(), 80);
}

fn clean_name(s: &str) -> Option<String> {
    names::clean_game_name(s)
}

#[cfg(unix)]
#[test]
fn folder_name_with_a_home_path_is_sanitized_everywhere() {
    let fx = Fixture::new("name_home");
    fx.loader_log();
    // A backslash is a legal character in a Unix file name.
    fx.game_folder("C:\\Users\\bob\\Zelda");
    let (b, files) = fx.run();
    let all = format!(
        "{}\n{}\n{}",
        b.issue_url,
        url_part(&b.issue_url, "title"),
        text(&files, "summary.txt")
    );
    assert!(!all.contains("bob"), "{all}");
    assert!(url_part(&b.issue_url, "title").contains("<USER>"));
    assert!(!b.summary_line.contains("bob"));
}

#[test]
fn new_files_are_in_the_zip_and_the_body_when_present() {
    let fx = Fixture::new("files_present");
    fx.loader_log();
    fx.write(
        "kanso/run.result",
        format!(
            "status=done\ntitle={TID}\nfirst_frame_ms=900\npresents=4\nstalled_ms=9000\nlast=DrawElements\nmissing_nvn=nvnA:3,nvnB:2,nvnC:1,nvnD:1,+4\n"
        ),
    );
    fx.write("kanso/crash.log", "exception at /Users/alice/x\n");
    let gaps: String = std::iter::once("# totals: 14 missing\n".to_owned())
        .chain((0..14).map(|i| format!("vs key={i:04x} calls=2\n")))
        .collect();
    fx.write(&format!("kanso/{TID}/shader_gaps.txt"), &gaps);
    fx.write(
        &format!("kanso/{TID}/switch2/skipped.json"),
        r#"{"skipped":[1]}"#,
    );
    fx.write("kanso/frame.bmp", vec![7u8; 5000]);
    let (b, files) = fx.run();
    for f in [
        "kanso/run.result",
        "kanso/crash.log",
        &format!("kanso/{TID}/shader_gaps.txt"),
        &format!("kanso/{TID}/switch2/skipped.json"),
        "kanso/frame.bmp",
    ] {
        assert!(files.contains_key(f), "{f} missing");
        assert!(b.included_files.iter().any(|x| x == f));
    }
    assert_eq!(files["kanso/frame.bmp"].len(), 5000);
    assert!(!text(&files, "kanso/crash.log").contains("alice"));
    let summary = text(&files, "summary.txt");
    assert!(summary.contains("Run result: frozen"), "{summary}");
    assert!(
        summary.contains("Shader keys missing from the pack: 14"),
        "{summary}"
    );
    assert!(summary.contains("  vs key=0000 calls=2"));
    assert!(summary.contains("  # totals: 14 missing"));
    assert!(!summary.contains("key=0009"), "only the first 10 lines");
    assert!(summary.contains("frame.bmp: included"));
    assert!(
        summary.contains("Missing NVN functions: nvnA, nvnB, nvnC (+5)"),
        "{summary}"
    );
    let body = url_part(&b.issue_url, "body");
    assert!(body.contains("**Run result:** frozen"), "{body}");
    assert!(body.contains("14 shader keys missing from the pack"));
    assert!(body.contains("**Missing NVN functions:** nvnA, nvnB, nvnC (+5)"));
}

#[test]
fn new_files_absent_are_skipped_without_error() {
    let fx = Fixture::new("files_absent");
    fx.loader_log();
    let (b, files) = fx.run();
    for f in [
        "run.result",
        "crash.log",
        "frame.bmp",
        "shader_gaps.txt",
        "skipped.json",
    ] {
        assert!(
            !files.keys().any(|k| k.ends_with(f)),
            "{f} should be absent"
        );
    }
    let summary = text(&files, "summary.txt");
    assert!(!summary.contains("Run result:"));
    assert!(!summary.contains("frame.bmp"));
    let body = url_part(&b.issue_url, "body");
    assert!(!body.contains("Run result"));
    assert!(!body.contains("shader keys"));
    assert!(!body.contains("Missing NVN"));
}

#[test]
fn shader_files_of_the_reported_title_are_found_when_many_titles_exist() {
    let fx = Fixture::new("many_titles");
    fx.loader_log();
    for i in 0..10 {
        fx.write(
            &format!("kanso/0100000000000{i:03X}/switch2/runtime.ini"),
            "a=1\n",
        );
    }
    fx.write(&format!("kanso/{TID}/shader_gaps.txt"), "1 missing\nvs 1\n");
    let (_, files) = fx.run();
    assert!(files.contains_key(&format!("kanso/{TID}/shader_gaps.txt")));
}

#[test]
fn frame_size_rule() {
    assert!(frame_fits(1_000_000, 6_000_000));
    assert!(frame_fits(0, 24_000_000));
    assert!(!frame_fits(1_000_000, 24_500_000));
    assert!(!frame_fits(0, 25_000_000));
    assert!(!frame_fits(u64::MAX, 1));
}

#[test]
fn big_frame_is_left_out_and_the_summary_says_so() {
    let fx = Fixture::new("frame_big");
    fx.loader_log();
    fx.write("kanso/frame.bmp", vec![0u8; 26_000_000]);
    let (b, files) = fx.run();
    assert!(!files.contains_key("kanso/frame.bmp"));
    assert!(b.zip_path.metadata().unwrap().len() < 25_000_000);
    let summary = text(&files, "summary.txt");
    assert!(summary.contains("frame.bmp: left out"), "{summary}");
    assert!(summary.contains("25 MB"));
}

#[test]
fn body_ends_with_the_attach_line_and_stays_short() {
    let fx = Fixture::new("body_long");
    let mut log = format!("tid={TID}\n");
    for i in 0..40 {
        log.push_str(&format!("error {i} {}\n", "\u{00e4}\u{4e2d}!".repeat(120)));
    }
    fx.write("kanso/loader.log", log);
    fx.write(
        "kanso/run.result",
        format!("status=fatal\nreason={}\n", "long reason ".repeat(60)),
    );
    let (b, _) = fx.run();
    assert!(
        b.issue_url.len() <= body::MAX_URL_LEN,
        "{}",
        b.issue_url.len()
    );
    let body = url_part(&b.issue_url, "body");
    let last = body.trim_end().lines().last().unwrap();
    assert!(
        last.starts_with("Please attach `kanso-bug-report-"),
        "{last}"
    );
    assert!(last.contains("cannot be worked on without it"));
    assert!(!last.contains('!'));
}

#[test]
fn url_falls_back_to_the_short_body_when_the_facts_are_huge() {
    let facts = body::BodyFacts {
        game_name: Some("G".repeat(80)),
        title_id: Some(TID.into()),
        companion_version: "1.0.0".into(),
        host: "macos/aarch64".into(),
        loader_version: Some("0.1.1".into()),
        outcome_line: Some("\u{4e2d}".repeat(4000)),
        shader_gaps: Some(3),
        missing_nvn_line: Some("n".repeat(3000)),
        file_count: 9,
        snippet: "x".repeat(5000),
        zip_name: "kanso-bug-report-1.zip".into(),
    };
    let url = body::issue_url("[Bug] t: ", &facts);
    assert!(url.len() <= body::MAX_URL_LEN);
    let body = url_part(&url, "body");
    assert!(body.contains(TID));
    assert!(body.trim_end().ends_with("cannot be worked on without it."));
}

#[test]
fn tail_bytes_cuts_on_a_character_boundary() {
    let s = "\u{4e2d}".repeat(10);
    let t = body::tail_bytes(&s, 7);
    assert_eq!(t.chars().count(), 2);
}

#[test]
fn shader_gap_lines_and_nvn_line_and_loader_version() {
    assert_eq!(body::count_shader_gap_lines("# c\n\n  \nvs 1\nfs 2\n"), 2);
    let m = crate::testrun::parse_missing_nvn("a:1,b:2,c:3,d:4,+6");
    assert_eq!(body::missing_nvn_line(&m).as_deref(), Some("a, b, c (+7)"));
    let m = crate::testrun::parse_missing_nvn("a:1,b:2");
    assert_eq!(body::missing_nvn_line(&m).as_deref(), Some("a, b"));
    assert_eq!(body::missing_nvn_line(&Default::default()), None);
    assert_eq!(
        body::loader_version_from_log(
            "STAGE0: arg0=sdmc:/switch/kanso/kanso-loader.nro\nkanso-loader v0.1.1 starting\n"
        )
        .as_deref(),
        Some("0.1.1")
    );
    assert_eq!(body::loader_version_from_log("nothing 1.2.3\n"), None);
}

#[test]
fn the_files_of_the_last_run_come_from_its_run_folder() {
    let fx = Fixture::new("run_folder");
    let dir = format!("kanso/logs/{}", TID.to_ascii_lowercase());
    fx.write(
        "kanso/logs/last.txt",
        format!("{}\n", TID.to_ascii_lowercase()),
    );
    fx.write(
        &format!("{dir}/loader.log"),
        format!("tid={TID}\nrun folder log\n"),
    );
    fx.write(&format!("{dir}/crash.log"), "CRASH bt=[main+0x10]\n");
    fx.write(
        &format!("{dir}/run.result"),
        format!("status=crash\ntitle={TID}\n"),
    );
    fx.write(&format!("{dir}/frame.bmp"), vec![1u8; 100]);
    // The run before, in prev/, is not the last run.
    fx.write(&format!("{dir}/prev/loader.log"), "older run\n");
    let (b, files) = fx.run();
    assert_eq!(b.title_id.as_deref(), Some(TID));
    assert!(text(&files, "kanso/loader.log").contains("run folder log"));
    assert!(text(&files, "kanso/crash.log").contains("main+0x10"));
    assert!(text(&files, "kanso/run.result").contains("status=crash"));
    assert_eq!(files["kanso/frame.bmp"].len(), 100);
}

#[test]
fn a_run_that_ended_before_the_title_id_was_known_is_read_from_kanso() {
    let fx = Fixture::new("early_end");
    let dir = format!("kanso/logs/{}", TID.to_ascii_lowercase());
    fx.write(
        "kanso/logs/last.txt",
        format!("{}\n", TID.to_ascii_lowercase()),
    );
    fx.write(&format!("{dir}/loader.log"), "the run before\n");
    fx.write(&format!("{dir}/crash.log"), "CRASH old\n");
    fx.write(
        "kanso/loader.log",
        format!("STAGE_INIT: userAppInit ok\nSTAGE0: main\ntid={TID}\n"),
    );
    let (_, files) = fx.run();
    assert!(text(&files, "kanso/loader.log").contains("STAGE0: main"));
    assert!(!files.contains_key("kanso/crash.log"));
}

#[test]
fn late_breadcrumbs_in_kanso_do_not_hide_the_run_folder() {
    // Run mario28: after the move to the run folder the loader wrote two more lines to /kanso/loader.log.
    let fx = Fixture::new("late_breadcrumbs");
    let dir = format!("kanso/logs/{}", TID.to_ascii_lowercase());
    fx.write(
        "kanso/logs/last.txt",
        format!("{}\n", TID.to_ascii_lowercase()),
    );
    fx.write(
        &format!("{dir}/loader.log"),
        format!("tid={TID}\nthe whole run\n"),
    );
    fx.write(
        &format!("{dir}/run.result"),
        format!("status=done\ntitle={TID}\npresents=9000\n"),
    );
    fx.write(
        "kanso/loader.log",
        "STAGE1: pre-linker\nSTAGE_OVK: init done ok=1\n",
    );
    let (_, files) = fx.run();
    assert!(text(&files, "kanso/loader.log").contains("the whole run"));
    assert!(text(&files, "kanso/run.result").contains("presents=9000"));
}
