//! 掃描、預覽、衝突檢查與轉換

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use aho_corasick::AhoCorasick;
use regex::Regex;
use tempfile::NamedTempFile;
use walkdir::WalkDir;

use crate::engine::{self, Hit, Outcome, hash_file};
use crate::error::IoContext;
use crate::mapfile::{self, FileRecord, HitRecord, JobRecord, Record, Rename};
use crate::matcher::Matcher;
use crate::report::{Issue, Report};
use crate::rules::Rule;
use crate::text::{Detection, TextKind, detect};
use crate::{Error, Result};

pub const DEFAULT_EXCLUDED_DIRS: [&str; 9] = [
    ".git",
    ".svn",
    ".hg",
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "__pycache__",
];

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub source: PathBuf,
    pub include: Vec<Regex>,
    pub exclude: Vec<Regex>,
    pub excluded_dirs: Vec<String>,
    /// 依名稱排除的檔案
    pub excluded_files: Vec<String>,
    /// 圖形介面勾選的檔案；`None` 代表不限制
    pub selected: Option<HashSet<String>>,
}

impl ScanOptions {
    pub fn new(source: impl Into<PathBuf>) -> Self {
        Self {
            source: source.into(),
            include: Vec::new(),
            exclude: Vec::new(),
            excluded_dirs: DEFAULT_EXCLUDED_DIRS.map(String::from).to_vec(),
            excluded_files: Vec::new(),
            selected: None,
        }
    }

    fn wants(&self, rel: &str) -> bool {
        (self.include.is_empty() || self.include.iter().any(|r| r.is_match(rel)))
            && !self.exclude.iter().any(|r| r.is_match(rel))
            && self.selected.as_ref().is_none_or(|s| s.contains(rel))
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    /// 相對路徑，以 `/` 分隔
    pub rel: String,
    pub path: PathBuf,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub single_file: bool,
    pub text: Vec<(Entry, TextKind)>,
    /// 未勾選或不支援的檔案
    pub other: Vec<(Entry, Issue)>,
}

/// 作業階段
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Scan,
    Preview,
    Conflicts,
    Convert,
    Restore,
    Copy,
    Rename,
}

/// 日誌事件，只含路徑、數量與狀態，不含字詞內容
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Stage(Stage),
    Converted { path: String, hits: usize },
    Restored { path: String, hits: usize },
    Copied { path: String },
    Issue { path: String, issue: Issue },
}

/// 進度回報與取消
pub struct Progress<'a> {
    pub on_file: &'a (dyn Fn(usize, usize, &str) + Sync),
    pub on_event: &'a (dyn Fn(Event) + Sync),
    pub cancel: &'a AtomicBool,
}

impl Progress<'_> {
    pub(crate) fn emit(&self, event: Event) {
        (self.on_event)(event);
    }

    /// 將報告中尚未記入日誌的項目送出
    pub(crate) fn issues(&self, report: &Report, sent: &mut usize) {
        for item in &report.items[*sent..] {
            self.emit(Event::Issue {
                path: item.path.clone(),
                issue: item.issue.clone(),
            });
        }
        *sent = report.items.len();
    }

    pub(crate) fn step(&self, done: usize, total: usize, name: &str) -> Result<()> {
        self.check()?;
        (self.on_file)(done, total, name);
        Ok(())
    }

    fn check(&self) -> Result<()> {
        if self.cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

pub(crate) fn relative(root: &Path, path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for c in path.strip_prefix(root).ok()?.components() {
        match c {
            Component::Normal(p) => parts.push(p.to_str()?),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// (可處理的候選檔案, 略過的項目)
pub type Listing = (Vec<Entry>, Vec<(Entry, Issue)>);

/// 列出資料夾中的檔案，略過排除目錄
pub fn list_files(options: &ScanOptions) -> Result<Listing> {
    let root = &options.source;
    let meta = fs::metadata(root).at(root)?;
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    if meta.is_file() {
        let rel = root
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        files.push(Entry {
            rel,
            path: root.clone(),
        });
        return Ok((files, skipped));
    }
    let walker = WalkDir::new(root)
        .follow_links(false)
        .sort_by_file_name()
        .into_iter();
    let walker = walker.filter_entry(|e| {
        e.depth() == 0
            || !e.file_type().is_dir()
            || !e
                .file_name()
                .to_str()
                .is_some_and(|n| options.excluded_dirs.iter().any(|d| d == n))
    });
    for item in walker {
        let item = match item {
            Ok(i) => i,
            Err(e) => {
                let path = e.path().unwrap_or(root).to_path_buf();
                let rel = path.display().to_string();
                skipped.push((Entry { rel, path }, Issue::Failed(e.to_string())));
                continue;
            }
        };
        let kind = item.file_type();
        if kind.is_dir() {
            continue;
        }
        let name = item.file_name().to_str();
        if name.is_some_and(|n| options.excluded_files.iter().any(|f| f == n)) {
            continue;
        }
        let path = item.path().to_path_buf();
        match relative(root, &path) {
            Some(rel) if kind.is_symlink() => skipped.push((Entry { rel, path }, Issue::Symlink)),
            Some(rel) => files.push(Entry { rel, path }),
            None => {
                let rel = path.to_string_lossy().into_owned();
                skipped.push((Entry { rel, path }, Issue::NonUnicodeName));
            }
        }
    }
    Ok((files, skipped))
}

pub fn scan(options: &ScanOptions, progress: &Progress) -> Result<Scan> {
    progress.emit(Event::Stage(Stage::Scan));
    let (files, skipped) = list_files(options)?;
    let single_file = options.source.is_file();
    let mut scan = Scan {
        single_file,
        other: skipped,
        ..Scan::default()
    };
    let total = files.len();
    for (i, entry) in files.into_iter().enumerate() {
        progress.step(i, total, &entry.rel)?;
        if !single_file && !options.wants(&entry.rel) {
            scan.other.push((entry, Issue::Unselected));
            continue;
        }
        match detect(&entry.path) {
            Ok(Detection::Text(kind)) => scan.text.push((entry, kind)),
            Ok(Detection::Binary) => scan.other.push((entry, Issue::Binary)),
            Ok(Detection::Unknown) => scan.other.push((entry, Issue::UnknownEncoding)),
            Err(e) => scan.other.push((entry, Issue::Failed(e.to_string()))),
        }
    }
    Ok(scan)
}

/// 使用者排除的命中：(相對路徑, 行, 欄)
pub type Exclusions = HashSet<(String, u64, u64)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Conflict {
    /// 替換結果已存在於原文
    AlreadyPresent {
        replacement: String,
        path: String,
    },
    /// 不同原始內容產生相同結果
    SameResult {
        replacement: String,
        originals: Vec<String>,
    },
    Unencodable {
        replacement: String,
        path: String,
    },
    NameCollision {
        path: String,
    },
    InvalidName {
        name: String,
    },
}

impl Conflict {
    /// 必須修正才能執行的衝突
    pub fn is_blocking(&self) -> bool {
        matches!(
            self,
            Self::Unencodable { .. } | Self::NameCollision { .. } | Self::InvalidName { .. }
        )
    }
}

#[derive(Debug)]
pub struct FilePreview {
    pub rel: String,
    pub kind: TextKind,
    pub source_hash: [u8; 32],
    pub hits: Vec<Hit>,
}

#[derive(Debug, Default)]
pub struct Preview {
    pub files: Vec<FilePreview>,
    pub renames: Vec<Rename>,
    pub conflicts: Vec<Conflict>,
    pub report: Report,
}

fn invalid_name(name: &str) -> bool {
    name.is_empty()
        || name == "."
        || name == ".."
        || name.ends_with(['.', ' '])
        || name.contains(|c: char| c.is_control() || "<>:\"/\\|?*".contains(c))
}

pub(crate) fn join_rel(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .fold(root.to_path_buf(), |p, part| p.join(part))
}

/// 依更名清單換算新的相對路徑
pub(crate) fn renamed(rel: &str, names: &HashMap<&str, &str>) -> String {
    let mut prefix = String::new();
    let mut out = Vec::new();
    for part in rel.split('/') {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);
        out.push(names.get(prefix.as_str()).copied().unwrap_or(part));
    }
    out.join("/")
}

pub(crate) fn name_map(renames: &[Rename]) -> HashMap<&str, &str> {
    renames
        .iter()
        .map(|r| (r.path.as_str(), r.new_name.as_str()))
        .collect()
}

fn plan_renames(
    scan: &Scan,
    matcher: &Matcher,
    include_other: bool,
    conflicts: &mut Vec<Conflict>,
) -> Vec<Rename> {
    let mut seen = BTreeSet::new();
    let mut renames = Vec::new();
    let rels: Vec<&str> = scan
        .text
        .iter()
        .map(|(e, _)| e.rel.as_str())
        .chain(
            scan.other
                .iter()
                .filter(|_| include_other)
                .map(|(e, _)| e.rel.as_str()),
        )
        .collect();
    for rel in &rels {
        let mut end = 0;
        for part in rel.split('/') {
            end += part.len();
            let prefix = &rel[..end];
            end += 1;
            if !seen.insert(prefix.to_string()) {
                continue;
            }
            let new_name = matcher.replace(part);
            if new_name != part {
                if invalid_name(&new_name) {
                    conflicts.push(Conflict::InvalidName { name: new_name });
                } else {
                    renames.push(Rename {
                        path: prefix.to_string(),
                        new_name,
                    });
                }
            }
        }
    }
    renames.sort_by_key(|r| std::cmp::Reverse(r.path.matches('/').count()));

    // 不分大小寫比對，涵蓋 Windows 與 macOS 的檔案系統
    let names = name_map(&renames);
    let mut targets: HashMap<String, &str> = HashMap::new();
    for prefix in &seen {
        let target = renamed(prefix, &names).to_lowercase();
        if let Some(other) = targets.insert(target, prefix)
            && (names.contains_key(prefix.as_str()) || names.contains_key(other))
        {
            conflicts.push(Conflict::NameCollision {
                path: prefix.clone(),
            });
        }
    }
    renames
}

/// 兩輪掃描：收集命中，再檢查替換結果是否已存在於原文
pub fn preview(
    scan: &Scan,
    matcher: &Matcher,
    excluded: &Exclusions,
    rename: bool,
    progress: &Progress,
) -> Result<Preview> {
    progress.emit(Event::Stage(Stage::Preview));
    let mut preview = Preview::default();
    let mut results: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let total = scan.text.len();
    for (i, (entry, kind)) in scan.text.iter().enumerate() {
        progress.step(i, total, &entry.rel)?;
        let skip = |l, c| excluded.contains(&(entry.rel.clone(), l, c));
        let outcome = engine::process(
            &entry.path,
            *kind,
            matcher,
            &mut io::sink(),
            &skip,
            &mut |_| {},
            &|| progress.cancelled(),
        );
        let outcome = match outcome {
            Ok(o) => o,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(Error::Cancelled),
            Err(e) => {
                preview
                    .report
                    .push(&entry.rel, Issue::Failed(e.to_string()));
                continue;
            }
        };
        for replacement in outcome.unencodable {
            let c = Conflict::Unencodable {
                replacement,
                path: entry.rel.clone(),
            };
            if !preview.conflicts.contains(&c) {
                preview.conflicts.push(c);
            }
        }
        for hit in &outcome.hits {
            results
                .entry(hit.replacement.clone())
                .or_default()
                .insert(hit.original.clone());
        }
        preview.files.push(FilePreview {
            rel: entry.rel.clone(),
            kind: *kind,
            source_hash: outcome.source_hash,
            hits: outcome.hits,
        });
    }

    for (replacement, originals) in &results {
        if originals.len() > 1 && !replacement.is_empty() {
            preview.conflicts.push(Conflict::SameResult {
                replacement: replacement.clone(),
                originals: originals.iter().cloned().collect(),
            });
        }
    }
    progress.emit(Event::Stage(Stage::Conflicts));
    find_existing(scan, matcher, excluded, &results, &mut preview, progress)?;
    if rename {
        preview.renames = plan_renames(scan, matcher, false, &mut preview.conflicts);
    }
    for (entry, issue) in &scan.other {
        preview.report.push(&entry.rel, issue.clone());
    }
    Ok(preview)
}

fn find_existing(
    scan: &Scan,
    matcher: &Matcher,
    excluded: &Exclusions,
    results: &BTreeMap<String, BTreeSet<String>>,
    preview: &mut Preview,
    progress: &Progress,
) -> Result<()> {
    let wanted: Vec<&String> = results.keys().filter(|r| !r.is_empty()).collect();
    if wanted.is_empty() {
        return Ok(());
    }
    let automaton = AhoCorasick::new(&wanted).map_err(|e| Error::Table(0, e.to_string()))?;
    let mut found: BTreeMap<usize, String> = BTreeMap::new();
    let total = scan.text.len();
    for (i, (entry, kind)) in scan.text.iter().enumerate() {
        progress.step(i, total, &entry.rel)?;
        if found.len() == wanted.len() {
            break;
        }
        let skip = |l, c| excluded.contains(&(entry.rel.clone(), l, c));
        let mut on_text = |text: &str| {
            for m in automaton.find_overlapping_iter(text) {
                found
                    .entry(m.pattern().as_usize())
                    .or_insert_with(|| entry.rel.clone());
            }
        };
        let result = engine::process(
            &entry.path,
            *kind,
            matcher,
            &mut io::sink(),
            &skip,
            &mut on_text,
            &|| progress.cancelled(),
        );
        if matches!(&result, Err(e) if e.kind() == io::ErrorKind::Interrupted) {
            return Err(Error::Cancelled);
        }
    }
    for (index, path) in found {
        preview.conflicts.push(Conflict::AlreadyPresent {
            replacement: wanted[index].clone(),
            path,
        });
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub enum Output {
    /// 另存：來源為資料夾時是輸出資料夾，來源為單檔時是輸出檔案
    To(PathBuf),
    InPlace,
}

#[derive(Debug, Clone)]
pub struct ConvertOptions {
    pub output: Output,
    pub map: PathBuf,
    pub password: Option<String>,
    pub keep_backup: bool,
    pub rename: bool,
    pub copy_unprocessed: bool,
    pub allow_conflicts: bool,
    pub excluded: Exclusions,
    /// 依命中清單執行時，各檔案在試跑當下的雜湊
    pub expected: Option<HashMap<String, [u8; 32]>>,
}

impl ConvertOptions {
    pub fn new(output: Output, map: impl Into<PathBuf>) -> Self {
        Self {
            output,
            map: map.into(),
            password: None,
            keep_backup: false,
            rename: false,
            copy_unprocessed: false,
            allow_conflicts: false,
            excluded: Exclusions::new(),
            expected: None,
        }
    }
}

#[derive(Debug, Default)]
pub struct Summary {
    pub files: usize,
    pub hits: usize,
    pub report: Report,
}

/// 取得絕對路徑；不存在的部分依最近的既有上層目錄解析
pub(crate) fn resolve(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path).at(path)?;
    let mut base = absolute.as_path();
    let mut tail = Vec::new();
    loop {
        if let Ok(real) = base.canonicalize() {
            return Ok(tail.iter().rev().fold(real, |p, part| p.join(part)));
        }
        match (base.parent(), base.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                base = parent;
            }
            _ => return Ok(absolute),
        }
    }
}

pub(crate) fn forbid_inside(path: &Path, root: &Path) -> Result<()> {
    if resolve(path)?.starts_with(resolve(root)?) {
        Err(Error::ForbiddenLocation(
            path.to_path_buf(),
            root.to_path_buf(),
        ))
    } else {
        Ok(())
    }
}

pub(crate) fn check_output(source: &Path, output: &Path, single_file: bool) -> Result<()> {
    if single_file {
        if output.exists() {
            return Err(Error::Exists(output.to_path_buf()));
        }
        return Ok(());
    }
    forbid_inside(output, source)?;
    forbid_inside(source, output)?;
    if output.exists() && (!output.is_dir() || fs::read_dir(output).at(output)?.next().is_some()) {
        return Err(Error::OutputNotEmpty(output.to_path_buf()));
    }
    Ok(())
}

/// 先寫同目錄暫存檔，供呼叫端決定何時取代目標
pub(crate) fn temp_beside(target: &Path) -> io::Result<NamedTempFile> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    NamedTempFile::new_in(parent)
}

pub(crate) fn commit(temp: NamedTempFile, target: &Path, like: &Path) -> io::Result<()> {
    temp.as_file().sync_all()?;
    fs::set_permissions(temp.path(), fs::metadata(like)?.permissions())?;
    temp.persist(target).map_err(|e| e.error)?;
    Ok(())
}

pub(crate) fn backup_dir(map: &Path) -> PathBuf {
    let mut name = map.as_os_str().to_os_string();
    name.push(".backup");
    PathBuf::from(name)
}

pub(crate) fn backup(path: &Path, dir: &Path, rel: &str) -> io::Result<PathBuf> {
    let target = join_rel(dir, rel);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::copy(path, &target)?;
    fs::OpenOptions::new()
        .write(true)
        .open(&target)?
        .sync_all()?;
    Ok(target)
}

/// 刪除備份及其空目錄
pub(crate) fn remove_backup(path: &Path, dir: &Path) -> io::Result<()> {
    fs::remove_file(path)?;
    let mut parent = path.parent();
    while let Some(p) = parent.filter(|p| p.starts_with(dir)) {
        if fs::remove_dir(p).is_err() {
            break;
        }
        parent = p.parent();
    }
    Ok(())
}

/// 依紀錄由轉換結果重建原始內容，回傳其雜湊
pub(crate) fn reconstruct_hash(path: &Path, hits: &[HitRecord]) -> io::Result<[u8; 32]> {
    let mut hasher = HashWriter::default();
    crate::restore::apply_by_offset(path, hits, &mut hasher)?;
    Ok(hasher.finish())
}

#[derive(Default)]
struct HashWriter(sha2::Sha256);

impl HashWriter {
    fn finish(self) -> [u8; 32] {
        use sha2::Digest;
        self.0.finalize().into()
    }
}

impl Write for HashWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        use sha2::Digest;
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn hit_record(h: Hit) -> HitRecord {
    HitRecord {
        out_offset: h.out_offset,
        original: h.original_bytes,
        replaced: h.replaced_bytes,
        before: h.anchor_before,
        after: h.anchor_after,
    }
}

pub fn convert(
    scan_options: &ScanOptions,
    rules: &[Rule],
    options: &ConvertOptions,
    progress: &Progress,
) -> Result<Summary> {
    let matcher = Matcher::new(rules)?;
    let source = &scan_options.source;
    let single_file = source.is_file();
    match &options.output {
        Output::To(out) => {
            check_output(source, out, single_file)?;
            if !single_file {
                forbid_inside(&options.map, out)?;
            }
        }
        Output::InPlace if !single_file => forbid_inside(&options.map, source)?,
        Output::InPlace => {}
    }
    if options.map.exists() {
        return Err(Error::Exists(options.map.clone()));
    }
    // 既有的備份資料夾可能是唯一的原始內容，不可覆蓋
    let backups = backup_dir(&options.map);
    if matches!(options.output, Output::InPlace) && backups.exists() {
        return Err(Error::Exists(backups));
    }

    let scan = scan(scan_options, progress)?;
    let preview = preview(&scan, &matcher, &options.excluded, false, progress)?;
    let mut conflicts = preview.conflicts;
    // 單檔另存時，輸出檔名由使用者指定
    let rename = options.rename && !(single_file && matches!(options.output, Output::To(_)));
    let copying = matches!(options.output, Output::To(_)) && options.copy_unprocessed;
    let renames = if rename {
        plan_renames(&scan, &matcher, copying, &mut conflicts)
    } else {
        Vec::new()
    };
    if conflicts.iter().any(Conflict::is_blocking)
        || (!options.allow_conflicts && !conflicts.is_empty())
    {
        return Err(Error::Conflicts(conflicts));
    }

    let in_place = matches!(options.output, Output::InPlace);
    let mut writer = mapfile::Writer::create(&options.map, options.password.as_deref())?;
    writer.append(&Record::Job(JobRecord {
        rules: rules.to_vec(),
        in_place,
        single_file,
        created_unix: SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
    }))?;
    writer.append(&Record::Renames(renames.clone()))?;

    let names = name_map(&renames);
    let mut summary = Summary::default();
    for (entry, issue) in &scan.other {
        summary.report.push(&entry.rel, issue.clone());
    }
    let mut recorded = 0u64;
    let mut sent = 0;
    progress.emit(Event::Stage(Stage::Convert));
    let total = scan.text.len();

    for (i, (entry, kind)) in scan.text.iter().enumerate() {
        progress.issues(&summary.report, &mut sent);
        progress.step(i, total, &entry.rel)?;
        let new_rel = renamed(&entry.rel, &names);
        let target = match &options.output {
            Output::To(out) if single_file => out.clone(),
            Output::To(out) => join_rel(out, &new_rel),
            Output::InPlace => entry.path.clone(),
        };
        let prepared = (|| -> io::Result<(NamedTempFile, Outcome)> {
            let temp = temp_beside(&target)?;
            let mut out = BufWriter::new(temp.as_file());
            let skip = |l, c| options.excluded.contains(&(entry.rel.clone(), l, c));
            let outcome = engine::process(
                &entry.path,
                *kind,
                &matcher,
                &mut out,
                &skip,
                &mut |_| {},
                &|| progress.cancelled(),
            )?;
            out.flush()?;
            drop(out);
            Ok((temp, outcome))
        })();
        let (temp, outcome) = match prepared {
            Ok(p) => p,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(Error::Cancelled),
            Err(e) => {
                summary
                    .report
                    .push(&entry.rel, Issue::Failed(e.to_string()));
                continue;
            }
        };
        if let Some(expected) = &options.expected {
            let changed = match expected.get(&entry.rel) {
                Some(hash) => *hash != outcome.source_hash,
                None => !outcome.hits.is_empty(),
            };
            if changed {
                summary.report.push(&entry.rel, Issue::ChangedSincePreview);
                continue;
            }
        }
        let hit_count = outcome.hits.len();
        if in_place && hit_count == 0 && new_rel == entry.rel {
            progress.emit(Event::Converted {
                path: entry.rel.clone(),
                hits: 0,
            });
            continue;
        }

        // 覆寫前先備份
        let mut saved = None;
        if in_place && hit_count > 0 {
            match backup(&entry.path, &backups, &entry.rel) {
                Ok(p) => saved = Some(p),
                Err(e) => {
                    summary
                        .report
                        .push(&entry.rel, Issue::Failed(e.to_string()));
                    continue;
                }
            }
        }

        // 紀錄先落盤，才改寫目標檔
        let record = FileRecord {
            path: entry.rel.clone(),
            new_path: new_rel,
            encoding: kind.encoding,
            source_hash: outcome.source_hash,
            output_hash: outcome.output_hash,
            hits: outcome.hits.into_iter().map(hit_record).collect(),
        };
        let record = Record::File(record);
        writer.append(&record)?;
        recorded += 1;
        let Record::File(record) = record else {
            continue;
        };

        let written = if in_place && hit_count == 0 {
            Ok(())
        } else {
            commit(temp, &target, &entry.path)
        };
        if let Err(e) = written {
            summary
                .report
                .push(&entry.rel, Issue::Failed(e.to_string()));
            if let Some(p) = saved {
                summary
                    .report
                    .push(&entry.rel, Issue::BackupKept(p.display().to_string()));
            }
            continue;
        }
        summary.files += 1;
        summary.hits += hit_count;
        progress.emit(Event::Converted {
            path: entry.rel.clone(),
            hits: hit_count,
        });

        if let Some(saved) = saved {
            let verified = hash_file(&target).is_ok_and(|h| h == record.output_hash)
                && reconstruct_hash(&target, &record.hits).is_ok_and(|h| h == record.source_hash);
            if !verified {
                let kept = saved.display().to_string();
                summary.report.push(&entry.rel, Issue::BackupKept(kept));
            } else if !options.keep_backup
                && let Err(e) = remove_backup(&saved, &backups)
            {
                summary
                    .report
                    .push(&entry.rel, Issue::Failed(e.to_string()));
            }
        }
    }

    progress.issues(&summary.report, &mut sent);
    match &options.output {
        Output::To(out) if copying && !single_file => {
            progress.emit(Event::Stage(Stage::Copy));
            for (entry, issue) in &scan.other {
                progress.check()?;
                if matches!(issue, Issue::Symlink | Issue::NonUnicodeName) {
                    continue;
                }
                let target = join_rel(out, &renamed(&entry.rel, &names));
                let copied = target
                    .parent()
                    .map_or(Ok(()), fs::create_dir_all)
                    .and_then(|()| fs::copy(&entry.path, &target));
                match copied {
                    Ok(_) => progress.emit(Event::Copied {
                        path: entry.rel.clone(),
                    }),
                    Err(e) => summary
                        .report
                        .push(&entry.rel, Issue::Failed(e.to_string())),
                }
            }
        }
        Output::InPlace => {
            let root = if single_file {
                source.parent().unwrap_or(Path::new("."))
            } else {
                source.as_path()
            };
            if !renames.is_empty() {
                progress.emit(Event::Stage(Stage::Rename));
            }
            for rename in &renames {
                let from = join_rel(root, &rename.path);
                let to = from.with_file_name(&rename.new_name);
                let result = if to.exists()
                    && rename.new_name.to_lowercase()
                        != from
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_lowercase()
                {
                    Err(io::Error::from(io::ErrorKind::AlreadyExists))
                } else {
                    fs::rename(&from, &to)
                };
                if let Err(e) = result {
                    summary
                        .report
                        .push(&rename.path, Issue::Failed(e.to_string()));
                }
            }
        }
        Output::To(_) => {}
    }

    progress.issues(&summary.report, &mut sent);
    writer.append(&Record::End { files: recorded })?;
    Ok(summary)
}

/// 命中清單的存放位置：不得位於來源或輸出資料夾內
pub fn check_plan_location(plan: &Path, folders: &[&Path]) -> Result<()> {
    folders
        .iter()
        .filter(|f| f.is_dir())
        .try_for_each(|f| forbid_inside(plan, f))
}
