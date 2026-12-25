//! 複製語言檔到執行檔旁

use std::fs;
use std::path::{Path, PathBuf};

/// 將 `lang/*.toml` 複製到輸出目錄，使建置結果可直接發布
fn copy_languages() {
    println!("cargo:rerun-if-changed=../../lang");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("set by cargo"));
    let profile = out
        .ancestors()
        .find(|p| p.file_name().is_some_and(|n| n == "build"))
        .and_then(Path::parent)
        .expect("OUT_DIR is inside the target folder");
    let target = profile.join("lang");
    fs::create_dir_all(&target).expect("create lang folder");
    for entry in fs::read_dir("../../lang").expect("read lang folder") {
        let entry = entry.expect("read lang folder");
        fs::copy(entry.path(), target.join(entry.file_name())).expect("copy language file");
    }
}

fn main() {
    copy_languages();
}
