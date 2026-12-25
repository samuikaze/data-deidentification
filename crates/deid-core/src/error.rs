use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, Error>;

/// 核心錯誤；顯示文字由各介面依語系翻譯，此處訊息僅供除錯
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("I/O: {0}: {1}")]
    Io(PathBuf, std::io::Error),
    #[error("invalid rule table at row {0}: {1}")]
    Table(usize, String),
    #[error("invalid hit list at row {0}")]
    Plan(usize),
    #[error("invalid reverse map file")]
    BadMap,
    #[error("password required")]
    PasswordRequired,
    #[error("wrong password or damaged map file")]
    BadPassword,
    #[error("path already exists: {0}")]
    Exists(PathBuf),
    #[error("output folder is not empty: {0}")]
    OutputNotEmpty(PathBuf),
    #[error("path must not be inside {1}: {0}")]
    ForbiddenLocation(PathBuf, PathBuf),
    #[error("conflicts found")]
    Conflicts(Vec<crate::job::Conflict>),
    #[error("cancelled")]
    Cancelled,
}

pub(crate) trait IoContext<T> {
    fn at(self, path: &std::path::Path) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn at(self, path: &std::path::Path) -> Result<T> {
        self.map_err(|e| Error::Io(path.to_path_buf(), e))
    }
}
