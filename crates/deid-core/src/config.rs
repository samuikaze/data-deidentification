//! 使用者設定 `config.toml`
//!
//! 可攜優先：平常存於執行檔旁，該處無法寫入時改存使用者目錄

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::bundle;
use crate::i18n::Lang;

/// 語言設定為此值時跟隨系統語系
pub const AUTO: &str = "auto";
const FILE_NAME: &str = "config.toml";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub language: String,
    pub show_log: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            language: AUTO.to_string(),
            show_log: false,
        }
    }
}

impl Config {
    /// 設定的語言不存在（例如語言檔已移除）時，同樣跟隨系統語系
    pub fn lang(&self, system_locale: Option<&str>) -> Lang {
        Lang::from_code(&self.language).unwrap_or_else(|| Lang::from_locale(system_locale))
    }
}

#[derive(Debug)]
pub struct Loaded {
    pub config: Config,
    /// 讀取或建立失敗的原因；此時使用預設設定
    pub problem: Option<String>,
}

#[derive(Debug, Default)]
pub struct Removal {
    pub removed: Vec<PathBuf>,
    /// 路徑與失敗原因
    pub failed: Vec<(PathBuf, String)>,
}

/// 設定檔的兩個可能位置，使用者目錄的檔案優先
#[derive(Debug, Clone)]
pub struct Store {
    portable: Option<PathBuf>,
    user: Option<PathBuf>,
    /// 目前使用中的設定檔
    current: Option<PathBuf>,
}

impl Store {
    pub fn discover() -> Self {
        // 應用程式包內不可寫入，只使用使用者目錄
        let portable = std::env::current_exe()
            .ok()
            .filter(|exe| bundle::resources(exe).is_none())
            .and_then(|exe| Some(exe.parent()?.join(FILE_NAME)));
        Self::new(portable, user_dir().map(|dir| dir.join(FILE_NAME)))
    }

    pub fn new(portable: Option<PathBuf>, user: Option<PathBuf>) -> Self {
        Self {
            portable,
            user,
            current: None,
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.current.as_deref()
    }

    /// 讀取設定；兩處都沒有檔案時建立預設設定。內容有誤的檔案保持原狀
    pub fn load(&mut self) -> Loaded {
        let mut loaded = self.read_existing();
        if self.current.is_none() {
            loaded.problem = self.save(&loaded.config).err().map(|e| e.to_string());
        }
        loaded
    }

    /// 只讀取，不建立任何檔案
    pub fn read_existing(&mut self) -> Loaded {
        let Some(path) = self.files().into_iter().next() else {
            self.current = None;
            return Loaded {
                config: Config::default(),
                problem: None,
            };
        };
        let loaded = read(&path);
        self.current = Some(path);
        loaded
    }

    /// 目前存在的設定檔，依讀取優先順序排列
    pub fn files(&self) -> Vec<PathBuf> {
        let mut files: Vec<PathBuf> = [&self.user, &self.portable]
            .into_iter()
            .flatten()
            .filter(|path| path.try_exists().unwrap_or(true))
            .cloned()
            .collect();
        files.dedup();
        files
    }

    /// 移除兩處的設定檔；個別失敗不影響其他檔案
    pub fn remove(&mut self) -> Removal {
        let mut removal = Removal::default();
        for path in self.files() {
            match fs::remove_file(&path) {
                Ok(()) => removal.removed.push(path),
                Err(e) => removal.failed.push((path, e.to_string())),
            }
        }
        // 使用者目錄內沒有其他檔案時一併移除，非空目錄會保留
        if let Some(dir) = self.user.as_ref().and_then(|path| path.parent()) {
            let _ = fs::remove_dir(dir);
        }
        self.current = self.files().into_iter().next();
        removal
    }

    /// 使用者目錄已有設定檔就寫該處，否則寫執行檔旁，失敗才改寫使用者目錄
    pub fn save(&mut self, config: &Config) -> io::Result<()> {
        let user_exists = self.user.as_ref().is_some_and(|path| path.is_file());
        if !user_exists && let Some(path) = &self.portable {
            match save(path, config) {
                Ok(()) => {
                    self.current = Some(path.clone());
                    return Ok(());
                }
                Err(e) if self.user.is_none() => return Err(e),
                Err(_) => {}
            }
        }
        let path = self.user.as_ref().ok_or(io::ErrorKind::NotFound)?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        save(path, config)?;
        self.current = Some(path.clone());
        Ok(())
    }
}

/// 各平台慣用的使用者設定目錄
fn user_dir() -> Option<PathBuf> {
    let var = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    let base = if cfg!(windows) {
        var("APPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        var("XDG_CONFIG_HOME").or_else(|| var("HOME").map(|home| home.join(".config")))
    };
    base.map(|dir| dir.join("deid"))
}

fn read(path: &Path) -> Loaded {
    let problem = |why: String| Loaded {
        config: Config::default(),
        problem: Some(format!("{}（{why}）", path.display())),
    };
    match fs::read_to_string(path) {
        Ok(text) => match toml::from_str(text.trim_start_matches('\u{feff}')) {
            Ok(config) => Loaded {
                config,
                problem: None,
            },
            Err(e) => problem(e.to_string()),
        },
        Err(e) => problem(e.to_string()),
    }
}

/// 先寫暫存檔再取代，避免中斷時留下不完整的設定
fn save(path: &Path, config: &Config) -> io::Result<()> {
    let body = toml::to_string(config).map_err(io::Error::other)?;
    let dir = path.parent().ok_or(io::ErrorKind::NotFound)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    writeln!(
        temp,
        "# language: \"auto\" 代表跟隨系統語言，或填入 lang/ 中的語言代碼"
    )?;
    writeln!(temp, "# show_log: 是否顯示作業日誌")?;
    temp.write_all(body.as_bytes())?;
    temp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn changed() -> Config {
        Config {
            language: "en".into(),
            show_log: true,
        }
    }

    #[test]
    fn writable_exe_folder_keeps_the_config_portable() {
        let dir = tempfile::tempdir().unwrap();
        let (portable, user) = (dir.path().join("a.toml"), dir.path().join("u/b.toml"));
        let mut store = Store::new(Some(portable.clone()), Some(user.clone()));
        let first = store.load();
        assert!(first.problem.is_none());
        assert_eq!(first.config, Config::default());
        store.save(&changed()).unwrap();
        assert_eq!(store.path(), Some(portable.as_path()));
        assert!(!user.exists());
        assert_eq!(store.load().config, changed());
    }

    #[test]
    fn unwritable_exe_folder_falls_back_to_the_user_folder() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("file");
        fs::write(&blocker, "").unwrap();
        let user = dir.path().join("u/b.toml");
        // 父層是檔案，寫入必定失敗
        let mut store = Store::new(Some(blocker.join("a.toml")), Some(user.clone()));
        store.save(&changed()).unwrap();
        assert_eq!(store.path(), Some(user.as_path()));
        assert_eq!(read(&user).config, changed());
    }

    #[test]
    fn user_file_overrides_the_shipped_default() {
        let dir = tempfile::tempdir().unwrap();
        let (portable, user) = (dir.path().join("a.toml"), dir.path().join("b.toml"));
        save(&portable, &Config::default()).unwrap();
        save(&user, &changed()).unwrap();
        let mut store = Store::new(Some(portable.clone()), Some(user.clone()));
        assert_eq!(store.load().config, changed());
        store.save(&Config::default()).unwrap();
        assert_eq!(store.path(), Some(user.as_path()));
    }

    #[test]
    fn invalid_file_is_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, "language = ").unwrap();
        let loaded = Store::new(Some(path.clone()), None).load();
        assert!(loaded.problem.is_some());
        assert_eq!(loaded.config, Config::default());
        assert_eq!(fs::read_to_string(&path).unwrap(), "language = ");
    }

    #[test]
    fn removal_clears_both_locations_without_recreating() {
        let dir = tempfile::tempdir().unwrap();
        let (portable, user) = (dir.path().join("a.toml"), dir.path().join("u/b.toml"));
        fs::create_dir(dir.path().join("u")).unwrap();
        save(&portable, &changed()).unwrap();
        save(&user, &changed()).unwrap();
        let mut store = Store::new(Some(portable.clone()), Some(user.clone()));
        let removal = store.remove();
        assert_eq!(removal.removed, [user.clone(), portable.clone()]);
        assert!(removal.failed.is_empty() && store.path().is_none());
        assert_eq!(store.read_existing().config, Config::default());
        assert!(!portable.exists() && !user.parent().unwrap().exists());
    }
}
