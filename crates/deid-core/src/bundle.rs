//! macOS 應用程式包（`.app`）的路徑

use std::path::{Path, PathBuf};

/// 執行檔位於 `X.app/Contents/MacOS/` 時，回傳 `Contents/Resources`
///
/// 程式包內容受簽章保護，資源須放在此處，且不可寫入設定
pub fn resources(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let app = contents.parent()?;
    let bundled = macos.file_name()? == "MacOS"
        && contents.file_name()? == "Contents"
        && app.extension()? == "app";
    bundled.then(|| contents.join("Resources"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_executables_inside_an_app_bundle_match() {
        assert_eq!(
            resources(Path::new("/Applications/DEID.app/Contents/MacOS/deid")),
            Some(PathBuf::from("/Applications/DEID.app/Contents/Resources"))
        );
        assert_eq!(resources(Path::new("/opt/deid/deid")), None);
        assert_eq!(resources(Path::new("/x/Contents/MacOS/deid")), None);
    }
}
