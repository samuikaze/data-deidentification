//! 滑鼠滾輪的捲動量跟隨系統設定

use eframe::egui;

/// 依系統設定的行數換算每格滾輪的捲動距離
pub fn apply(ui: &egui::Ui) {
    let Some(lines) = system_lines() else {
        return;
    };
    let speed = if lines == u32::MAX {
        // 系統設定為一次捲動一個畫面
        ui.ctx().content_rect().height() * 0.8
    } else {
        lines as f32 * ui.text_style_height(&egui::TextStyle::Body)
    };
    ui.ctx()
        .options_mut(|o| o.input_options.line_scroll_speed = speed);
}

#[cfg(windows)]
fn system_lines() -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETWHEELSCROLLLINES, SystemParametersInfoW,
    };
    let mut lines = 0u32;
    // SAFETY: 此查詢只會將一個 u32 寫入指標所指的變數
    let ok =
        unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, (&raw mut lines).cast(), 0) };
    (ok != 0).then_some(lines)
}

/// 其他平台沿用框架預設值
#[cfg(not(windows))]
fn system_lines() -> Option<u32> {
    None
}
