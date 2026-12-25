// 圖形介面程式不配置主控台
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    match deid_gui::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // 沒有主控台可輸出，以對話框顯示啟動失敗原因
            rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("deid")
                .set_description(e)
                .show();
            ExitCode::FAILURE
        }
    }
}
