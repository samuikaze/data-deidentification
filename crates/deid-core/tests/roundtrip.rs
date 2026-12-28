use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;

use deid_core::Error;
use deid_core::job::{ConvertOptions, Event, Output, Progress, ScanOptions, Stage, convert};
use deid_core::restore::{RestoreOptions, restore};
use deid_core::rules::{Mode, Rule};

fn rule(original: &str, replacement: &str, mode: Mode) -> Rule {
    Rule {
        original: original.into(),
        replacement: replacement.into(),
        mode,
    }
}

fn run<T>(f: impl FnOnce(&Progress) -> T) -> T {
    let cancel = AtomicBool::new(false);
    f(&Progress {
        on_file: &|_, _, _| {},
        on_event: &|_| {},
        cancel: &cancel,
    })
}

fn rules() -> Vec<Rule> {
    vec![
        rule("測試公司", "XX 公司", Mode::Literal),
        rule("測試", "OO", Mode::Literal),
        rule("acme", "ZZZ", Mode::IgnoreCase),
        rule(r"(\d{4})-\d{3}-\d{3}", "$1-***-***", Mode::Regex),
    ]
}

fn utf16le(s: &str) -> Vec<u8> {
    [0xFF, 0xFE]
        .into_iter()
        .chain(s.encode_utf16().flat_map(u16::to_le_bytes))
        .collect()
}

const TEXT: &str = "測試公司的測試\r\nACME 電話 0912-345-678\n尾行 acme";

fn make_project(root: &Path) -> Vec<(&'static str, Vec<u8>)> {
    let big5 = encoding_rs::BIG5
        .encode("測試公司，許功蓋\r\n")
        .0
        .into_owned();
    let files = vec![
        ("utf8.txt", TEXT.as_bytes().to_vec()),
        ("sub/big5.txt", big5),
        ("sub/utf16.txt", utf16le(TEXT)),
        ("測試公司/acme.md", b"plain\n".to_vec()),
        ("image.bin", vec![0, 1, 2, 3, 0, 0, 7]),
    ];
    for (rel, bytes) in &files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }
    files
}

fn assert_same(root: &Path, files: &[(&str, Vec<u8>)]) {
    for (rel, bytes) in files {
        assert_eq!(&fs::read(root.join(rel)).unwrap(), bytes, "{rel}");
    }
}

fn restore_options(
    dir: &Path,
    target: &Path,
    output: Output,
    password: Option<&str>,
) -> RestoreOptions {
    RestoreOptions {
        target: target.into(),
        map: dir.join("m.deidmap"),
        password: password.map(Into::into),
        output,
        keep_backup: false,
    }
}

#[test]
fn copy_with_rename_and_encryption_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let (src, out, back) = (
        dir.path().join("src"),
        dir.path().join("out"),
        dir.path().join("back"),
    );
    let files = make_project(&src);
    let mut options = ConvertOptions::new(Output::To(out.clone()), dir.path().join("m.deidmap"));
    options.password = Some("pw".into());
    options.rename = true;
    options.copy_unprocessed = true;
    options.allow_conflicts = true;
    let summary = run(|p| convert(&ScanOptions::new(&src), &rules(), &options, p)).unwrap();
    assert!(!summary.report.has_failures(), "{:?}", summary.report);
    let converted = fs::read_to_string(out.join("utf8.txt")).unwrap();
    assert_eq!(converted, "XX 公司的OO\r\nZZZ 電話 0912-***-***\n尾行 ZZZ");
    assert!(out.join("XX 公司/ZZZ.md").is_file());
    assert_same(&src, &files);

    let wrong = restore_options(dir.path(), &out, Output::To(back.clone()), Some("no"));
    assert!(matches!(
        run(|p| restore(&wrong, p)),
        Err(Error::BadPassword)
    ));
    let right = restore_options(dir.path(), &out, Output::To(back.clone()), Some("pw"));
    let summary = run(|p| restore(&right, p)).unwrap();
    assert!(!summary.report.has_failures(), "{:?}", summary.report);
    assert_same(&back, &files);
}

#[test]
fn in_place_removes_backup_and_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("src");
    let files = make_project(&src);
    let mut options = ConvertOptions::new(Output::InPlace, dir.path().join("m.deidmap"));
    options.rename = true;
    options.allow_conflicts = true;
    let summary = run(|p| convert(&ScanOptions::new(&src), &rules(), &options, p)).unwrap();
    assert!(!summary.report.has_failures(), "{:?}", summary.report);
    assert!(src.join("XX 公司/ZZZ.md").is_file());
    assert!(!dir.path().join("m.deidmap.backup").exists());

    let back = restore_options(dir.path(), &src, Output::InPlace, None);
    let summary = run(|p| restore(&back, p)).unwrap();
    assert!(!summary.report.has_failures(), "{:?}", summary.report);
    assert_same(&src, &files);
}

#[test]
fn edited_file_is_restored_by_context() {
    let dir = tempfile::tempdir().unwrap();
    let (src, out) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    fs::write(&src, "客戶：測試公司。\n").unwrap();
    let options = ConvertOptions::new(Output::To(out.clone()), dir.path().join("m.deidmap"));
    run(|p| convert(&ScanOptions::new(&src), &rules(), &options, p)).unwrap();
    let edited = format!("新增一行\n{}", fs::read_to_string(&out).unwrap());
    fs::write(&out, edited).unwrap();

    let back = restore_options(dir.path(), &out, Output::InPlace, None);
    let summary = run(|p| restore(&back, p)).unwrap();
    assert!(!summary.report.has_failures(), "{:?}", summary.report);
    assert_eq!(
        fs::read_to_string(&out).unwrap(),
        "新增一行\n客戶：測試公司。\n"
    );
}

#[test]
fn conflicts_stop_before_writing_anything() {
    let dir = tempfile::tempdir().unwrap();
    let (src, out) = (dir.path().join("a.txt"), dir.path().join("b.txt"));
    fs::write(&src, "XX 公司 與 測試公司\n").unwrap();
    let options = ConvertOptions::new(Output::To(out.clone()), dir.path().join("m.deidmap"));
    let result = run(|p| convert(&ScanOptions::new(&src), &rules(), &options, p));
    assert!(matches!(result, Err(Error::Conflicts(_))));
    assert!(!out.exists() && !dir.path().join("m.deidmap").exists());
}

#[test]
fn map_inside_output_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let (src, out) = (dir.path().join("src"), dir.path().join("out"));
    make_project(&src);
    let options = ConvertOptions::new(Output::To(out.clone()), out.join("m.deidmap"));
    let result = run(|p| convert(&ScanOptions::new(&src), &rules(), &options, p));
    assert!(matches!(result, Err(Error::ForbiddenLocation(..))));
}

#[test]
fn single_file_rename_in_place_round_trips() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("測試公司.txt");
    fs::write(&src, "測試公司\n").unwrap();
    let mut options = ConvertOptions::new(Output::InPlace, dir.path().join("m.deidmap"));
    options.rename = true;
    run(|p| convert(&ScanOptions::new(&src), &rules(), &options, p)).unwrap();
    let renamed = dir.path().join("XX 公司.txt");
    assert!(renamed.is_file() && !src.exists());

    let back = restore_options(dir.path(), &renamed, Output::InPlace, None);
    let summary = run(|p| restore(&back, p)).unwrap();
    assert!(!summary.report.has_failures(), "{:?}", summary.report);
    assert_eq!(fs::read_to_string(&src).unwrap(), "測試公司\n");
}

#[test]
fn existing_backup_folder_is_never_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("a.txt");
    fs::write(&src, "測試公司\n").unwrap();
    fs::create_dir(dir.path().join("m.deidmap.backup")).unwrap();
    let options = ConvertOptions::new(Output::InPlace, dir.path().join("m.deidmap"));
    let result = run(|p| convert(&ScanOptions::new(&src), &rules(), &options, p));
    assert!(matches!(result, Err(Error::Exists(_))));
    assert_eq!(fs::read_to_string(&src).unwrap(), "測試公司\n");
}

#[test]
fn excluded_names_skip_both_files_and_folders() {
    let dir = tempfile::tempdir().unwrap();
    make_project(dir.path());
    let mut options = ScanOptions::new(dir.path());
    options.excluded_dirs = vec!["sub".into()];
    options.excluded_files = vec!["utf8.txt".into()];
    let (files, _) = deid_core::job::list_files(&options).unwrap();
    let names: Vec<_> = files.iter().map(|f| f.rel.as_str()).collect();
    assert_eq!(names, ["image.bin", "測試公司/acme.md"]);
}

#[test]
fn events_describe_stages_and_files_without_terms() {
    let dir = tempfile::tempdir().unwrap();
    let (src, out) = (dir.path().join("src"), dir.path().join("out"));
    make_project(&src);
    let mut options = ConvertOptions::new(Output::To(out), dir.path().join("m.deidmap"));
    options.allow_conflicts = true;
    let events = std::sync::Mutex::new(Vec::new());
    let cancel = AtomicBool::new(false);
    let progress = Progress {
        on_file: &|_, _, _| {},
        on_event: &|e| events.lock().unwrap().push(e),
        cancel: &cancel,
    };
    let summary = convert(&ScanOptions::new(&src), &rules(), &options, &progress).unwrap();
    let events = events.into_inner().unwrap();
    assert!(events.contains(&Event::Stage(Stage::Convert)));
    let converted = events
        .iter()
        .filter(|e| matches!(e, Event::Converted { .. }))
        .count();
    let issues = events
        .iter()
        .filter(|e| matches!(e, Event::Issue { .. }))
        .count();
    assert_eq!(converted, summary.files);
    assert_eq!(issues, summary.report.items.len());
}

#[test]
fn selected_ip_addresses_round_trip_without_touching_longer_ones() {
    let dir = tempfile::tempdir().unwrap();
    let (src, out, back) = (
        dir.path().join("src"),
        dir.path().join("out"),
        dir.path().join("back"),
    );
    std::fs::create_dir(&src).unwrap();
    let text = "a=10.0.0.1:80\r\nb=10.0.0.12\nc=110.0.0.1 v10.0.0.1 fe80::1\n";
    std::fs::write(src.join("hosts.txt"), text).unwrap();
    let scanned = run(|p| {
        let scan = deid_core::job::scan(&ScanOptions::new(&src), p)?;
        deid_core::ip::scan(&scan, p)
    })
    .unwrap()
    .0;
    let listed: Vec<&str> = scanned.iter().map(|f| f.address.as_str()).collect();
    assert_eq!(listed, ["10.0.0.1", "10.0.0.12", "110.0.0.1", "fe80::1"]);

    let rules = [
        deid_core::ip::rule("10.0.0.1", "192.0.2.1"),
        deid_core::ip::rule("fe80::1", "2001:db8::1"),
    ];
    let map = dir.path().join("m.deidmap");
    let options = ConvertOptions::new(Output::To(out.clone()), &map);
    run(|p| convert(&ScanOptions::new(&src), &rules, &options, p)).unwrap();
    assert_eq!(
        std::fs::read_to_string(out.join("hosts.txt")).unwrap(),
        "a=192.0.2.1:80\r\nb=10.0.0.12\nc=110.0.0.1 v10.0.0.1 2001:db8::1\n"
    );
    let options = restore_options(dir.path(), &out, Output::To(back.clone()), None);
    run(|p| deid_core::restore::restore(&options, p)).unwrap();
    assert_eq!(
        std::fs::read_to_string(back.join("hosts.txt")).unwrap(),
        text
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]
    #[test]
    fn any_text_round_trips(text in "(測試|公司|acme|AcMe|0912-345-678|XX|\r\n|\n| |許|a){0,60}") {
        let dir = tempfile::tempdir().unwrap();
        let (src, out, back) =
            (dir.path().join("a"), dir.path().join("b"), dir.path().join("c"));
        fs::write(&src, &text).unwrap();
        let mut options =
            ConvertOptions::new(Output::To(out.clone()), dir.path().join("m.deidmap"));
        options.allow_conflicts = true;
        run(|p| convert(&ScanOptions::new(&src), &rules(), &options, p)).unwrap();
        let undo = restore_options(dir.path(), &out, Output::To(back.clone()), None);
        run(|p| restore(&undo, p)).unwrap();
        proptest::prop_assert_eq!(fs::read(&back).unwrap(), text.into_bytes());
    }
}
