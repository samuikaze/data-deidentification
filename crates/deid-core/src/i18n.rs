//! 多語系訊息：英文內嵌作為備援，其他語言由執行檔旁的 `lang/*.toml` 載入

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;

use crate::Error;
use crate::bundle;
use crate::job::{Conflict, Event, Stage};
use crate::report::{Issue, Report};

const ENGLISH: &str = include_str!("../../../lang/en.toml");
const FALLBACK: &str = "en";

#[derive(Debug, Deserialize)]
struct LanguageFile {
    name: String,
    /// 內嵌字型缺字時使用的字型檔名，需與語言檔放在同一資料夾
    font: Option<String>,
    messages: BTreeMap<String, String>,
}

#[derive(Debug)]
pub struct Language {
    pub code: String,
    pub name: String,
    pub font: Option<PathBuf>,
    messages: BTreeMap<String, String>,
}

impl Language {
    fn parse(code: &str, text: &str, dir: &Path) -> Result<Self, String> {
        let file: LanguageFile = toml::from_str(text).map_err(|e| e.to_string())?;
        // 只接受單純的檔名，避免語言檔指向資料夾以外的位置
        let font = file
            .font
            .filter(|f| Path::new(f).file_name().is_some_and(|n| n == f.as_str()))
            .map(|f| dir.join(f));
        Ok(Self {
            code: code.to_string(),
            name: file.name,
            font,
            messages: file.messages,
        })
    }
}

#[derive(Debug)]
pub struct Catalog {
    languages: Vec<Language>,
    fallback: usize,
    /// 無法載入的語言檔
    pub warnings: Vec<String>,
}

impl Catalog {
    /// 載入內嵌英文與資料夾中的語言檔；同代碼的檔案逐條覆寫內建文字
    pub fn load(dir: Option<&Path>) -> Self {
        let mut warnings = Vec::new();
        let mut languages: BTreeMap<String, Language> = BTreeMap::new();
        match Language::parse(FALLBACK, ENGLISH, Path::new("")) {
            Ok(english) => {
                languages.insert(FALLBACK.to_string(), english);
            }
            Err(e) => warnings.push(e),
        }
        let entries = dir.and_then(|d| fs::read_dir(d).ok().map(|e| (d, e)));
        if let Some((dir, entries)) = entries {
            for path in entries.filter_map(|e| e.ok().map(|e| e.path())) {
                if path.extension().is_none_or(|x| x != "toml") {
                    continue;
                }
                let Some(code) = path.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                let loaded = fs::read_to_string(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|text| Language::parse(code, &text, dir));
                match loaded {
                    Ok(language) => match languages.get_mut(code) {
                        Some(existing) => {
                            existing.name = language.name;
                            existing.font = language.font;
                            existing.messages.extend(language.messages);
                        }
                        None => {
                            languages.insert(code.to_string(), language);
                        }
                    },
                    Err(e) => warnings.push(format!("{}（{e}）", path.display())),
                }
            }
        }
        let languages: Vec<Language> = languages.into_values().collect();
        let fallback = languages
            .iter()
            .position(|l| l.code == FALLBACK)
            .unwrap_or_default();
        Self {
            languages,
            fallback,
            warnings,
        }
    }

    pub fn languages(&self) -> &[Language] {
        &self.languages
    }

    fn position(&self, code: &str) -> Option<usize> {
        self.languages
            .iter()
            .position(|l| l.code.eq_ignore_ascii_case(code))
    }

    /// 依系統語系挑選：代碼完全相同者優先，其次同語系，最後英文
    fn matching(&self, locale: &str) -> usize {
        let locale = locale.replace('_', "-");
        let primary = |code: &str| code.split('-').next().unwrap_or("").to_ascii_lowercase();
        let wanted = primary(&locale);
        self.position(&locale)
            .or_else(|| (wanted == "zh").then(|| self.position("zh-TW")).flatten())
            .or_else(|| {
                self.languages
                    .iter()
                    .position(|l| primary(&l.code) == wanted)
            })
            .unwrap_or(self.fallback)
    }

    fn lookup(&self, index: usize, key: &str) -> Option<&str> {
        [index, self.fallback]
            .into_iter()
            .find_map(|i| self.languages.get(i)?.messages.get(key))
            .map(String::as_str)
    }
}

/// 單次掃描代入 `{名稱}`，代入的值不會再被展開
fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let found = values.iter().find_map(|(name, value)| {
            let after = rest[1..].strip_prefix(name)?.strip_prefix('}')?;
            Some((*value, after))
        });
        match found {
            Some((value, after)) => {
                out.push_str(value);
                rest = after;
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// 語言檔資料夾：執行檔旁的 `lang`，應用程式包則在 `Resources` 內
fn language_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let base = match bundle::resources(&exe) {
        Some(resources) => resources,
        None => exe.parent()?.to_path_buf(),
    };
    Some(base.join("lang"))
}

pub fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| Catalog::load(language_dir().as_deref()))
}

/// 已載入語言的代號
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Lang(usize);

impl Lang {
    pub fn all() -> impl Iterator<Item = Lang> {
        (0..catalog().languages.len()).map(Lang)
    }

    pub fn from_code(code: &str) -> Option<Self> {
        catalog().position(code).map(Self)
    }

    pub fn from_locale(locale: Option<&str>) -> Self {
        Self(match locale {
            Some(l) => catalog().matching(l),
            None => catalog().fallback,
        })
    }

    pub fn code(self) -> &'static str {
        catalog()
            .languages
            .get(self.0)
            .map_or(FALLBACK, |l| &l.code)
    }

    /// 語言自身的名稱，供語言清單顯示
    pub fn name(self) -> &'static str {
        catalog()
            .languages
            .get(self.0)
            .map_or(FALLBACK, |l| &l.name)
    }

    pub fn lookup(self, key: &str) -> Option<&'static str> {
        catalog().lookup(self.0, key)
    }

    /// 取得訊息；所有語言都缺少時回傳鍵值本身
    pub fn t(self, key: &'static str) -> &'static str {
        self.lookup(key).unwrap_or(key)
    }

    pub fn fmt(self, key: &'static str, values: &[(&str, &str)]) -> String {
        fill(self.t(key), values)
    }

    /// 核心以 `reason.*` 鍵值表示的原因；其他文字（系統或函式庫訊息）原樣顯示
    fn reason(self, why: &str) -> String {
        let (key, name) = why.split_once(':').unwrap_or((why, ""));
        match self.lookup(key).filter(|_| key.starts_with("reason.")) {
            Some(text) => fill(text, &[("name", name)]),
            None => why.to_string(),
        }
    }

    pub fn error(self, e: &Error) -> String {
        let path = |p: &Path| p.display().to_string();
        match e {
            Error::Io(p, e) => self.fmt("error.io", &[("path", &path(p)), ("why", &e.to_string())]),
            Error::Table(row, why) => self.fmt(
                "error.table",
                &[("row", &row.to_string()), ("why", &self.reason(why))],
            ),
            Error::Plan(row) => self.fmt("error.plan", &[("row", &row.to_string())]),
            Error::BadMap => self.t("error.bad_map").to_string(),
            Error::PasswordRequired => self.t("error.password_required").to_string(),
            Error::BadPassword => self.t("error.bad_password").to_string(),
            Error::Exists(p) => self.fmt("error.exists", &[("path", &path(p))]),
            Error::OutputNotEmpty(p) => self.fmt("error.output_not_empty", &[("path", &path(p))]),
            Error::ForbiddenLocation(p, root) => self.fmt(
                "error.forbidden_location",
                &[("path", &path(p)), ("root", &path(root))],
            ),
            Error::Conflicts(_) => self.t("error.conflicts").to_string(),
            Error::Cancelled => self.t("error.cancelled").to_string(),
        }
    }

    pub fn conflict(self, c: &Conflict) -> String {
        match c {
            Conflict::AlreadyPresent { replacement, path } => self.fmt(
                "conflict.already_present",
                &[("replacement", replacement), ("path", path)],
            ),
            Conflict::SameResult {
                replacement,
                originals,
            } => {
                let shown: Vec<_> = originals.iter().take(5).cloned().collect();
                self.fmt(
                    "conflict.same_result",
                    &[
                        ("replacement", replacement),
                        ("originals", &shown.join(", ")),
                        ("count", &originals.len().to_string()),
                    ],
                )
            }
            Conflict::Unencodable { replacement, path } => self.fmt(
                "conflict.unencodable",
                &[("replacement", replacement), ("path", path)],
            ),
            Conflict::NameCollision { path } => {
                self.fmt("conflict.name_collision", &[("path", path)])
            }
            Conflict::InvalidName { name } => self.fmt("conflict.invalid_name", &[("name", name)]),
        }
    }

    pub fn issue(self, i: &Issue) -> String {
        match i {
            Issue::Binary => self.t("issue.binary").to_string(),
            Issue::UnknownEncoding => self.t("issue.unknown_encoding").to_string(),
            Issue::Unselected => self.t("issue.unselected").to_string(),
            Issue::Symlink => self.t("issue.symlink").to_string(),
            Issue::NonUnicodeName => self.t("issue.non_unicode_name").to_string(),
            Issue::Failed(why) => self.fmt("issue.failed", &[("why", &self.reason(why))]),
            Issue::ChangedSincePreview => self.t("issue.changed").to_string(),
            Issue::NeedsManual(n) => self.fmt("issue.needs_manual", &[("count", &n.to_string())]),
            Issue::Missing => self.t("issue.missing").to_string(),
            Issue::BackupKept(p) => self.fmt("issue.backup_kept", &[("path", p)]),
        }
    }

    /// 日誌中的一行
    pub fn event(self, event: &Event) -> String {
        match event {
            Event::Stage(stage) => match stage {
                Stage::Scan => self.t("log.stage.scan"),
                Stage::Preview => self.t("log.stage.preview"),
                Stage::Conflicts => self.t("log.stage.conflicts"),
                Stage::Convert => self.t("log.stage.convert"),
                Stage::Restore => self.t("log.stage.restore"),
                Stage::Copy => self.t("log.stage.copy"),
                Stage::Rename => self.t("log.stage.rename"),
            }
            .to_string(),
            Event::Converted { path, hits: 0 } => self.fmt("log.unchanged", &[("path", path)]),
            Event::Converted { path, hits } => self.fmt(
                "log.converted",
                &[("path", path), ("hits", &hits.to_string())],
            ),
            Event::Restored { path, hits } => self.fmt(
                "log.restored",
                &[("path", path), ("hits", &hits.to_string())],
            ),
            Event::Copied { path } => self.fmt("log.copied", &[("path", path)]),
            Event::Issue { path, issue } => self.fmt(
                "log.issue",
                &[("path", path), ("issue", &self.issue(issue))],
            ),
        }
    }

    pub fn report(self, report: &Report) -> String {
        report
            .items
            .iter()
            .map(|i| format!("{}\t{}\n", i.path, self.issue(&i.issue)))
            .collect()
    }
}

/// 將作業報告寫到逆向轉換檔旁（`<檔名>.report.txt`）
pub fn write_report(
    lang: Lang,
    report: &Report,
    map: &std::path::Path,
) -> std::io::Result<Option<std::path::PathBuf>> {
    if report.items.is_empty() {
        return Ok(None);
    }
    let mut name = map.as_os_str().to_os_string();
    name.push(".report.txt");
    let path = std::path::PathBuf::from(name);
    std::fs::File::create(&path)?.write_all(lang.report(report).as_bytes())?;
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn repo(path: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path)
    }

    fn placeholders(s: &str) -> BTreeSet<String> {
        let re = regex::Regex::new(r"\{([a-z_]+)\}").unwrap();
        re.captures_iter(s).map(|c| c[1].to_string()).collect()
    }

    #[test]
    fn shipped_languages_have_the_same_keys_and_placeholders() {
        let catalog = Catalog::load(Some(&repo("lang")));
        assert!(catalog.warnings.is_empty(), "{:?}", catalog.warnings);
        let english = &catalog.languages[catalog.fallback].messages;
        for language in catalog.languages() {
            let keys: Vec<_> = language.messages.keys().collect();
            assert_eq!(
                keys,
                english.keys().collect::<Vec<_>>(),
                "{}",
                language.code
            );
            for (key, text) in &language.messages {
                assert_eq!(placeholders(text), placeholders(&english[key]), "{key}");
            }
        }
    }

    #[test]
    fn messages_contain_no_colons() {
        let catalog = Catalog::load(Some(&repo("lang")));
        for language in catalog.languages() {
            for (key, text) in &language.messages {
                assert!(!text.contains([':', '：']), "{} {key}", language.code);
            }
        }
    }

    #[test]
    fn every_key_used_in_code_exists() {
        let catalog = Catalog::load(None);
        let re = regex::Regex::new(r#"\.(?:t|fmt)\(\s*"([a-z0-9_.]+)""#).unwrap();
        let mut used = 0;
        for entry in walkdir::WalkDir::new(repo("crates")) {
            let entry = entry.unwrap();
            if entry.path().extension().is_none_or(|x| x != "rs") {
                continue;
            }
            for c in re.captures_iter(&fs::read_to_string(entry.path()).unwrap()) {
                assert!(
                    catalog.lookup(catalog.fallback, &c[1]).is_some(),
                    "{}",
                    &c[1]
                );
                used += 1;
            }
        }
        assert!(used > 80, "{used}");
    }

    #[test]
    fn every_reason_used_in_code_exists() {
        let catalog = Catalog::load(None);
        let re = regex::Regex::new(r#""(reason\.[a-z_]+)[:"]"#).unwrap();
        for entry in walkdir::WalkDir::new(repo("crates")) {
            let entry = entry.unwrap();
            if entry.path().extension().is_none_or(|x| x != "rs") {
                continue;
            }
            for c in re.captures_iter(&fs::read_to_string(entry.path()).unwrap()) {
                assert!(
                    catalog.lookup(catalog.fallback, &c[1]).is_some(),
                    "{}",
                    &c[1]
                );
            }
        }
    }

    #[test]
    fn external_files_add_and_override_with_english_fallback() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("ja.toml"),
            "name = \"日本語\"\nfont = \"../x.ttf\"\n[messages]\n\"gui.cancel\" = \"中止\"\n",
        )
        .unwrap();
        fs::write(dir.path().join("broken.toml"), "name = ").unwrap();
        let catalog = Catalog::load(Some(dir.path()));
        assert_eq!(catalog.warnings.len(), 1);
        let ja = catalog.matching("ja_JP");
        assert_eq!(catalog.lookup(ja, "gui.cancel"), Some("中止"));
        assert_eq!(catalog.lookup(ja, "gui.continue"), Some("Continue"));
        assert_eq!(catalog.languages()[ja].font, None);
        assert_eq!(catalog.matching("fr-FR"), catalog.fallback);
    }

    #[test]
    fn substituted_values_are_not_expanded_again() {
        assert_eq!(
            fill("{a} {b} {c}", &[("a", "{b}"), ("b", "2")]),
            "{b} 2 {c}"
        );
    }
}
