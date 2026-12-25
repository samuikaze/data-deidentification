//! 配色、間距與共用元件

use eframe::egui::{
    self, Color32, CornerRadius, FontId, Frame, Margin, RichText, Stroke, TextStyle, Theme,
};

pub const CONTENT_WIDTH: f32 = 880.0;
const RADIUS: u8 = 8;

#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Color32,
    pub surface: Color32,
    pub field: Color32,
    pub border: Color32,
    pub hover: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub on_accent: Color32,
    pub danger: Color32,
    pub success: Color32,
    pub warning: Color32,
}

const LIGHT: Palette = Palette {
    background: Color32::from_rgb(244, 245, 248),
    surface: Color32::from_rgb(255, 255, 255),
    field: Color32::from_rgb(249, 250, 251),
    border: Color32::from_rgb(222, 225, 232),
    hover: Color32::from_rgb(238, 240, 246),
    text: Color32::from_rgb(28, 32, 43),
    muted: Color32::from_rgb(103, 111, 128),
    accent: Color32::from_rgb(79, 70, 229),
    accent_soft: Color32::from_rgb(232, 231, 252),
    on_accent: Color32::WHITE,
    danger: Color32::from_rgb(200, 45, 55),
    success: Color32::from_rgb(22, 130, 82),
    warning: Color32::from_rgb(170, 100, 0),
};

const DARK: Palette = Palette {
    background: Color32::from_rgb(17, 19, 24),
    surface: Color32::from_rgb(27, 30, 37),
    field: Color32::from_rgb(20, 22, 28),
    border: Color32::from_rgb(52, 57, 69),
    hover: Color32::from_rgb(40, 44, 55),
    text: Color32::from_rgb(232, 234, 240),
    muted: Color32::from_rgb(150, 157, 173),
    accent: Color32::from_rgb(129, 122, 248),
    accent_soft: Color32::from_rgb(47, 45, 88),
    on_accent: Color32::from_rgb(16, 16, 30),
    danger: Color32::from_rgb(248, 113, 113),
    success: Color32::from_rgb(74, 201, 143),
    warning: Color32::from_rgb(240, 180, 70),
};

pub fn palette(ui: &egui::Ui) -> Palette {
    if ui.visuals().dark_mode { DARK } else { LIGHT }
}

fn style(style: &mut egui::Style, p: Palette) {
    for (text, size) in [
        (TextStyle::Heading, 18.0),
        (TextStyle::Body, 14.0),
        (TextStyle::Button, 14.0),
        (TextStyle::Small, 12.0),
        (TextStyle::Monospace, 13.0),
    ] {
        let family = if text == TextStyle::Monospace {
            egui::FontFamily::Monospace
        } else {
            egui::FontFamily::Proportional
        };
        style.text_styles.insert(text, FontId::new(size, family));
    }
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(14.0, 6.0);
    style.spacing.interact_size.y = 30.0;
    style.spacing.icon_width = 18.0;
    // 介面上的說明文字不可選取複製，輸入框不受影響
    style.interaction.selectable_labels = false;

    let v = &mut style.visuals;
    v.panel_fill = p.background;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(14);
    v.menu_corner_radius = CornerRadius::same(RADIUS);
    v.extreme_bg_color = p.field;
    v.faint_bg_color = p.field;
    v.weak_text_color = Some(p.muted);
    v.warn_fg_color = p.warning;
    v.error_fg_color = p.danger;
    v.hyperlink_color = p.accent;
    v.selection.bg_fill = p.accent_soft;
    v.selection.stroke = Stroke::new(1.0, p.accent);

    let w = &mut v.widgets;
    for (state, fill, border) in [
        (&mut w.noninteractive, p.surface, p.border),
        (&mut w.inactive, p.surface, p.border),
        (&mut w.hovered, p.hover, p.accent),
        (&mut w.active, p.accent_soft, p.accent),
        (&mut w.open, p.hover, p.border),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, border);
        state.fg_stroke = Stroke::new(1.0, p.text);
        state.corner_radius = CornerRadius::same(RADIUS);
        state.expansion = 0.0;
    }
}

pub fn apply(ctx: &egui::Context) {
    ctx.style_mut_of(Theme::Light, |s| style(s, LIGHT));
    ctx.style_mut_of(Theme::Dark, |s| style(s, DARK));
}

/// 固定寬度上限並置中的內容欄
pub fn column(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let available = ui.available_width();
    let width = available.min(CONTENT_WIDTH);
    ui.horizontal(|ui| {
        ui.add_space(((available - width) / 2.0).max(0.0));
        ui.vertical(|ui| {
            ui.set_width(width);
            add(ui);
        });
    });
}

/// 一個操作區塊的卡片
pub fn card(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui)) {
    let p = palette(ui);
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).heading().strong());
            ui.add_space(4.0);
            add(ui);
        });
    ui.add_space(6.0);
}

/// 主要操作按鈕
pub fn primary(ui: &mut egui::Ui, enabled: bool, text: &str) -> bool {
    let p = palette(ui);
    let button = egui::Button::new(RichText::new(text).color(p.on_accent).strong())
        .fill(p.accent)
        .stroke(Stroke::NONE)
        .min_size(egui::vec2(140.0, 36.0));
    ui.add_enabled(enabled, button).clicked()
}

/// 同一列平均分配時的單格寬度
pub fn share(ui: &egui::Ui, count: usize) -> f32 {
    let gaps = ui.spacing().item_spacing.x * (count - 1) as f32;
    ((ui.available_width() - gaps) / count as f32).floor()
}

/// 指定寬度、高度與一般控制項一致的按鈕
pub fn button(ui: &mut egui::Ui, width: f32, text: &str) -> bool {
    let height = ui.spacing().interact_size.y;
    ui.add_sized([width, height], egui::Button::new(text))
        .clicked()
}

/// 分段切換鈕
pub fn segment(ui: &mut egui::Ui, width: f32, selected: bool, text: &str) -> bool {
    let p = palette(ui);
    let (color, fill, border) = if selected {
        (p.accent, p.accent_soft, p.accent)
    } else {
        (p.muted, Color32::TRANSPARENT, p.border)
    };
    let (hover_color, hover_fill) = if selected {
        (p.accent, p.accent_soft.lerp_to_gamma(p.accent, 0.15))
    } else {
        (p.text, p.hover)
    };

    // 樣式寫在各互動狀態上，直接指定按鈕顏色會蓋掉 hover 效果
    let saved = ui.visuals().widgets.clone();
    let widgets = &mut ui.visuals_mut().widgets;
    for (state, color, fill, border) in [
        (&mut widgets.inactive, color, fill, border),
        (&mut widgets.hovered, hover_color, hover_fill, p.accent),
        (&mut widgets.active, p.accent, p.accent_soft, p.accent),
    ] {
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, border);
        state.fg_stroke = Stroke::new(1.0, color);
    }
    let height = ui.spacing().interact_size.y;
    let response = ui.add_sized([width, height], egui::Button::new(text));
    ui.visuals_mut().widgets = saved;
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

/// 開關元件，可用鍵盤聚焦與切換
pub fn toggle(ui: &mut egui::Ui, on: &mut bool, label: &str) {
    let p = palette(ui);
    let (rect, mut response) = ui.allocate_exact_size(egui::vec2(44.0, 24.0), egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), *on, label)
    });
    let t = ui.ctx().animate_bool(response.id, *on);
    let radius = rect.height() / 2.0;
    let fill = p.border.lerp_to_gamma(p.accent, t);
    ui.painter().rect_filled(rect, radius, fill);
    if response.hovered() || response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(2.0),
            radius + 2.0,
            Stroke::new(1.0, p.accent),
            egui::StrokeKind::Outside,
        );
    }
    let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), t);
    ui.painter()
        .circle_filled(egui::pos2(x, rect.center().y), radius - 3.0, Color32::WHITE);
}

/// 設定項目一列：左側名稱與說明，右側控制項
pub fn setting(ui: &mut egui::Ui, title: &str, hint: &str, add: impl FnOnce(&mut egui::Ui)) {
    const CONTROL_WIDTH: f32 = 150.0;
    let p = palette(ui);
    ui.horizontal(|ui| {
        let width = ui.available_width() - CONTROL_WIDTH - ui.spacing().item_spacing.x;
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(title).strong());
            ui.label(RichText::new(hint).small().color(p.muted));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add);
    });
}

/// 彈出視窗外框
pub fn dialog_frame(visuals: &egui::Visuals) -> Frame {
    let p = if visuals.dark_mode { DARK } else { LIGHT };
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(16))
        .inner_margin(Margin::same(22))
        .shadow(egui::Shadow {
            offset: [0, 12],
            blur: 32,
            spread: 0,
            color: Color32::from_black_alpha(60),
        })
}

/// 彈出視窗右上角的關閉鈕，滑過時淡入圓形底色
pub fn close_button(ui: &mut egui::Ui, label: &str) -> bool {
    let p = palette(ui);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(36.0, 36.0), egui::Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let active = response.hovered() || response.has_focus();
    let t = ui.ctx().animate_bool(response.id, active);
    let painter = ui.painter();
    painter.circle_filled(rect.center(), 18.0, p.hover.gamma_multiply(t));
    let stroke = Stroke::new(2.0, p.muted.lerp_to_gamma(p.text, t));
    for (x, y) in [(7.0, 7.0), (7.0, -7.0)] {
        let arm = egui::vec2(x, y);
        painter.line_segment([rect.center() - arm, rect.center() + arm], stroke);
    }
    response.on_hover_text(label).clicked()
}
