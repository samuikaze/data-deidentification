use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use deid_core::config::{self, Config};
use deid_core::i18n::{Lang, catalog, write_report};
use deid_core::ip::{self, Found};
use deid_core::job::{
    self, Conflict, ConvertOptions, DEFAULT_EXCLUDED_DIRS, Event, Exclusions, Output, Preview,
    ScanOptions, Summary,
};
use deid_core::logline::{self, Level};
use deid_core::matcher::Matcher;
use deid_core::restore::{RestoreOptions, restore};
use deid_core::rules::{Mode, Rule, parse_csv, to_csv};
use deid_core::{Error, mapfile};
use eframe::egui;

use crate::scroll;
use crate::task::Task;
use crate::theme;

const FONT: &[u8] = include_bytes!("../assets/NotoSansTC-Regular.otf");

#[derive(PartialEq, Clone, Copy)]
enum Tab {
    Convert,
    Restore,
}

/// 日誌一行；保留事件本身，切換語言時可重新翻譯
enum Entry {
    Event(Event),
    Finished,
    Stopped(Error),
}

enum Done {
    Listed(Result<Vec<String>, Error>),
    IpScanned(Result<Vec<Found>, Error>),
    Previewed(Result<Preview, Error>),
    /// 第二個值是作業報告的基準路徑
    Finished(Result<Summary, Error>, PathBuf),
}

enum Dialog {
    Overwrite,
    Conflicts(Vec<Conflict>),
    Restore,
}

/// 掃描到的位址與使用者的選擇
struct IpRow {
    found: Found,
    replacement: String,
    selected: bool,
}

pub struct App {
    lang: Lang,
    store: config::Store,
    /// 選項視窗內是否正在確認移除設定檔
    confirm_remove: bool,
    /// 移除設定檔的結果
    removal_note: Vec<String>,
    settings: Config,
    /// 選項視窗編輯中的設定，按下確定才套用
    draft: Option<Config>,
    /// 選項視窗淡出中，值代表是否套用
    closing: Option<bool>,
    /// 視窗焦點狀態，取得焦點時重新讀取系統設定
    focused: Option<bool>,
    /// 時間與內容
    log: Vec<(String, Entry)>,
    /// 日誌含檔名，另存時不得放進這些資料夾
    log_forbidden: Vec<PathBuf>,
    tab: Tab,
    /// 按下主要按鈕但缺必填項目後，才顯示尚缺清單
    show_missing: bool,
    task: Option<Task<Done>>,
    dialog: Option<Dialog>,
    message: Vec<String>,

    source: String,
    rules: Vec<Rule>,
    excluded_names: String,
    ips: Vec<IpRow>,
    ip_scanned: bool,
    files: Vec<(String, bool)>,
    filter: String,
    preview: Option<Preview>,
    /// 預覽中每一列對應的 (檔案索引, 命中索引)
    rows: Vec<(usize, usize)>,
    excluded: Exclusions,

    in_place: bool,
    output: String,
    map: String,
    keep_backup: bool,
    rename: bool,
    copy_unprocessed: bool,
    encrypt: bool,
    password: String,
    repeat: String,

    target: String,
    restore_map: String,
    restore_in_place: bool,
    restore_output: String,
    restore_password: String,
    restore_keep_backup: bool,
}

/// 內嵌字型之外，再載入語言檔指定的字型作為備援
fn install_font(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut names = vec!["cjk".to_string()];
    fonts
        .font_data
        .insert("cjk".into(), Arc::new(egui::FontData::from_static(FONT)));
    for language in catalog().languages() {
        let Some(bytes) = language.font.as_ref().and_then(|p| std::fs::read(p).ok()) else {
            continue;
        };
        // 損毀的字型檔會讓繪圖函式庫中止，只接受可辨識的字型檔頭
        let known = [&b"OTTO"[..], &[0, 1, 0, 0], b"ttcf", b"true"];
        if known.iter().any(|head| bytes.starts_with(head)) {
            fonts.font_data.insert(
                language.code.clone(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            names.push(language.code.clone());
        }
    }
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        fonts
            .families
            .entry(family)
            .or_default()
            .extend(names.iter().cloned());
    }
    ctx.set_fonts(fonts);
}

/// 按鈕文字與開啟對話框的函式
type Picker<'a> = (&'a str, fn() -> Option<PathBuf>);

/// 欄位右側按鈕保留的寬度
const BUTTON_WIDTH: f32 = 130.0;
const VERSION: &str = concat!("v", env!("CARGO_PKG_VERSION"));
/// 選項視窗淡入淡出秒數
const FADE: f32 = 0.18;

/// 規則列中固定寬度的欄位
const ARROW_WIDTH: f32 = 14.0;
const MODE_WIDTH: f32 = 120.0;
const COUNT_WIDTH: f32 = 90.0;
const REMOVE_WIDTH: f32 = 20.0;

/// 扣掉固定欄位後，原始與替換字詞各佔一半
fn rule_field_width(ui: &egui::Ui) -> f32 {
    let fixed = ARROW_WIDTH + MODE_WIDTH + REMOVE_WIDTH + ui.spacing().item_spacing.x * 4.0;
    ((ui.available_width() - fixed) / 2.0).floor().max(100.0)
}

/// 右側接固定寬度按鈕時，輸入框可用的寬度
fn field_width(ui: &egui::Ui, buttons: usize) -> f32 {
    let taken = (BUTTON_WIDTH + ui.spacing().item_spacing.x) * buttons as f32;
    (ui.available_width() - taken).max(120.0)
}

fn field_label(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).small().weak());
}

fn password_field(ui: &mut egui::Ui, width: f32, value: &mut String, hint: &str) {
    ui.add(
        egui::TextEdit::singleline(value)
            .password(true)
            .hint_text(hint)
            .margin(egui::Margin::symmetric(8, 6))
            .desired_width(width),
    );
}

/// 路徑欄位：可輸入，也可用對話框挑選
fn path_row(ui: &mut egui::Ui, label: &str, value: &mut String, buttons: &[Picker]) -> bool {
    let mut changed = false;
    field_label(ui, label);
    ui.horizontal(|ui| {
        let width = field_width(ui, buttons.len());
        let edit = egui::TextEdit::singleline(value)
            .margin(egui::Margin::symmetric(8, 6))
            .desired_width(width);
        changed |= ui.add(edit).changed();
        for (text, pick) in buttons {
            if theme::button(ui, BUTTON_WIDTH, text)
                && let Some(path) = pick()
            {
                *value = path.display().to_string();
                changed = true;
            }
        }
    });
    changed
}

fn pick_file() -> Option<PathBuf> {
    rfd::FileDialog::new().pick_file()
}

fn pick_folder() -> Option<PathBuf> {
    rfd::FileDialog::new().pick_folder()
}

fn save_file() -> Option<PathBuf> {
    rfd::FileDialog::new().save_file()
}

fn save_map() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("deidmap", &["deidmap"])
        .save_file()
}

fn open_map() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .add_filter("deidmap", &["deidmap"])
        .pick_file()
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_font(&cc.egui_ctx);
        theme::apply(&cc.egui_ctx);
        let locale = sys_locale::get_locale();
        let mut store = config::Store::discover();
        let loaded = store.load();
        let (settings, problem) = (loaded.config, loaded.problem);
        let lang = settings.lang(locale.as_deref());
        let mut message = catalog().warnings.clone();
        message.extend(problem.map(|why| lang.fmt("config.invalid", &[("why", &why)])));
        Self {
            lang,
            store,
            confirm_remove: false,
            removal_note: Vec::new(),
            settings,
            draft: None,
            closing: None,
            focused: None,
            log: Vec::new(),
            log_forbidden: Vec::new(),
            tab: Tab::Convert,
            show_missing: false,
            task: None,
            dialog: None,
            message,
            source: String::new(),
            rules: vec![Rule::default()],
            excluded_names: DEFAULT_EXCLUDED_DIRS.join(", "),
            ips: Vec::new(),
            ip_scanned: false,
            files: Vec::new(),
            filter: String::new(),
            preview: None,
            rows: Vec::new(),
            excluded: Exclusions::new(),
            in_place: false,
            output: String::new(),
            map: String::new(),
            keep_backup: false,
            rename: false,
            copy_unprocessed: false,
            encrypt: false,
            password: String::new(),
            repeat: String::new(),
            target: String::new(),
            restore_map: String::new(),
            restore_in_place: false,
            restore_output: String::new(),
            restore_password: String::new(),
            restore_keep_backup: false,
        }
    }

    /// 使用者變更的選項寫回設定檔
    fn save_settings(&mut self) {
        if let Err(e) = self.store.save(&self.settings) {
            let why = e.to_string();
            self.message = vec![self.lang.fmt("config.not_saved", &[("why", &why)])];
        }
    }

    fn reset_log(&mut self, forbidden: PathBuf) {
        self.log.clear();
        self.log_forbidden = vec![forbidden];
    }

    fn invalidate(&mut self) {
        self.preview = None;
        self.rows.clear();
        self.excluded.clear();
    }

    fn active_rules(&self) -> Vec<Rule> {
        self.rules
            .iter()
            .filter(|r| !r.original.is_empty())
            .cloned()
            .chain(
                self.ips
                    .iter()
                    .filter(|row| row.selected)
                    .map(|row| ip::rule(&row.found.address, &row.replacement)),
            )
            .collect()
    }

    fn scan_options(&self) -> ScanOptions {
        let mut options = ScanOptions::new(self.source.trim());
        options.excluded_dirs = self
            .excluded_names
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        // 預設項目（build、target 等）只代表資料夾，避免誤排除同名檔案
        options.excluded_files = options
            .excluded_dirs
            .iter()
            .filter(|n| !DEFAULT_EXCLUDED_DIRS.contains(&n.as_str()))
            .cloned()
            .collect();
        if options.source.is_dir() && !self.files.is_empty() {
            let selected: HashSet<String> = self
                .files
                .iter()
                .filter(|(_, on)| *on)
                .map(|(f, _)| f.clone())
                .collect();
            options.selected = Some(selected);
        }
        options
    }

    fn list(&mut self, ctx: &egui::Context) {
        self.files.clear();
        self.ips.clear();
        self.ip_scanned = false;
        self.invalidate();
        if !PathBuf::from(self.source.trim()).is_dir() {
            return;
        }
        let options = self.scan_options();
        self.task = Some(Task::spawn(ctx, move |_| {
            Done::Listed(
                job::list_files(&options).map(|(f, _)| f.into_iter().map(|e| e.rel).collect()),
            )
        }));
    }

    fn start_ip_scan(&mut self, ctx: &egui::Context) {
        self.message.clear();
        if self.source.trim().is_empty() {
            let items = self.lang.t("gui.need_source");
            self.message
                .push(self.lang.fmt("gui.need", &[("items", items)]));
            return;
        }
        let options = self.scan_options();
        self.reset_log(options.source.clone());
        self.task = Some(Task::spawn(ctx, move |progress| {
            Done::IpScanned(
                job::scan(&options, progress)
                    .and_then(|scan| ip::scan(&scan, progress).map(|(found, _)| found)),
            )
        }));
    }

    /// 重新掃描時保留使用者先前對同一位址的設定
    fn set_addresses(&mut self, found: Vec<Found>) {
        let suggested = ip::suggest(&found);
        let mut previous: std::collections::HashMap<String, (String, bool)> = self
            .ips
            .drain(..)
            .map(|row| (row.found.address, (row.replacement, row.selected)))
            .collect();
        self.ips = found
            .into_iter()
            .zip(suggested)
            .map(|(found, suggested)| {
                let (replacement, selected) = previous
                    .remove(&found.address)
                    .unwrap_or_else(|| (suggested, !found.is_special()));
                IpRow {
                    found,
                    replacement,
                    selected,
                }
            })
            .collect();
        self.ip_scanned = true;
        self.invalidate();
    }

    fn ip_list(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        if theme::button(ui, ui.available_width(), lang.t("gui.ip_scan")) {
            let ctx = ui.ctx().clone();
            self.start_ip_scan(&ctx);
        }
        if self.ips.is_empty() {
            let key = if self.ip_scanned {
                "gui.ip_none"
            } else {
                "gui.ip_hint"
            };
            ui.weak(lang.lookup(key).unwrap_or(key));
            return;
        }
        let mut set = None;
        let mut changed = false;
        ui.horizontal(|ui| {
            let width = theme::share(ui, 2);
            if theme::button(ui, width, lang.t("gui.select_all")) {
                set = Some(true);
            }
            if theme::button(ui, width, lang.t("gui.select_none")) {
                set = Some(false);
            }
        });
        if let Some(on) = set {
            self.ips.iter_mut().for_each(|row| row.selected = on);
            changed = true;
        }
        list_frame(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("ips")
                .max_height(200.0)
                .min_scrolled_height(200.0)
                .auto_shrink([false, true])
                .show_rows(
                    ui,
                    ui.spacing().interact_size.y,
                    self.ips.len(),
                    |ui, range| {
                        for row in &mut self.ips[range] {
                            ui.horizontal(|ui| {
                                let width = ui.available_width() * 0.4;
                                ui.allocate_ui_with_layout(
                                    egui::vec2(width, ui.spacing().interact_size.y),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_width(width);
                                        changed |= ui
                                            .checkbox(&mut row.selected, &row.found.address)
                                            .changed();
                                    },
                                );
                                let hits = row.found.hits.to_string();
                                let files = row.found.files.to_string();
                                let args = [("hits", hits.as_str()), ("files", files.as_str())];
                                ui.add_sized(
                                    [COUNT_WIDTH + 20.0, 30.0],
                                    egui::Label::new(
                                        egui::RichText::new(lang.fmt("gui.ip_count", &args)).weak(),
                                    )
                                    .truncate(),
                                );
                                let edit = egui::TextEdit::singleline(&mut row.replacement)
                                    .margin(egui::Margin::symmetric(8, 6))
                                    .desired_width(ui.available_width());
                                changed |= ui.add_enabled(row.selected, edit).changed();
                            });
                        }
                    },
                );
        });
        if changed {
            self.invalidate();
        }
    }

    fn start_preview(&mut self, ctx: &egui::Context) {
        self.message.clear();
        self.invalidate();
        let matcher = match Matcher::new(&self.active_rules()) {
            Ok(m) => m,
            Err(e) => return self.message.push(self.lang.error(&e)),
        };
        let options = self.scan_options();
        self.reset_log(options.source.clone());
        let rename = self.rename;
        self.task = Some(Task::spawn(ctx, move |progress| {
            Done::Previewed(job::scan(&options, progress).and_then(|scan| {
                job::preview(&scan, &matcher, &Exclusions::new(), rename, progress)
            }))
        }));
    }

    fn start_convert(&mut self, ctx: &egui::Context, allow_conflicts: bool) {
        self.message.clear();
        let map = PathBuf::from(self.map.trim());
        let output = if self.in_place {
            Output::InPlace
        } else {
            Output::To(self.output.trim().into())
        };
        self.reset_log(match &output {
            Output::To(path) => path.clone(),
            Output::InPlace => self.source.trim().into(),
        });
        let mut options = ConvertOptions::new(output, &map);
        options.keep_backup = self.keep_backup;
        options.rename = self.rename;
        options.copy_unprocessed = self.copy_unprocessed;
        options.allow_conflicts = allow_conflicts;
        options.password = self.encrypt.then(|| self.password.clone());
        options.excluded = self.excluded.clone();
        options.expected = self.preview.as_ref().map(|p| {
            p.files
                .iter()
                .map(|f| (f.rel.clone(), f.source_hash))
                .collect()
        });
        let rules = self.active_rules();
        let scan = self.scan_options();
        self.task = Some(Task::spawn(ctx, move |progress| {
            Done::Finished(job::convert(&scan, &rules, &options, progress), map)
        }));
    }

    fn start_restore(&mut self, ctx: &egui::Context) {
        self.message.clear();
        let map = PathBuf::from(self.restore_map.trim());
        let options = RestoreOptions {
            target: self.target.trim().into(),
            map: map.clone(),
            password: (!self.restore_password.is_empty()).then(|| self.restore_password.clone()),
            output: if self.restore_in_place {
                Output::InPlace
            } else {
                Output::To(self.restore_output.trim().into())
            },
            keep_backup: self.restore_keep_backup,
        };
        self.reset_log(match &options.output {
            Output::To(path) => path.clone(),
            Output::InPlace => options.target.clone(),
        });
        let mut report_base = map.into_os_string();
        report_base.push(".restore");
        self.task = Some(Task::spawn(ctx, move |progress| {
            Done::Finished(restore(&options, progress), report_base.into())
        }));
    }

    fn receive(&mut self) {
        let Some(task) = &self.task else {
            return;
        };
        let done = task.poll();
        // 先取結果再取事件，結束前送出的事件不會遺漏
        self.log.extend(
            task.events()
                .into_iter()
                .map(|(time, event)| (time, Entry::Event(event))),
        );
        let Some(done) = done else {
            return;
        };
        self.task = None;
        let lang = self.lang;
        match &done {
            Done::Listed(_) => {}
            Done::IpScanned(Ok(_)) => self.log.push((logline::now(), Entry::Finished)),
            Done::IpScanned(Err(_)) => {}
            Done::Previewed(Ok(_)) | Done::Finished(Ok(_), _) => {
                self.log.push((logline::now(), Entry::Finished))
            }
            Done::Previewed(Err(_)) | Done::Finished(Err(_), _) => {}
        }
        match done {
            Done::Listed(Ok(files)) => {
                self.files = files.into_iter().map(|f| (f, true)).collect();
            }
            Done::IpScanned(Ok(found)) => self.set_addresses(found),
            Done::Previewed(Ok(preview)) => {
                self.rows = preview
                    .files
                    .iter()
                    .enumerate()
                    .flat_map(|(f, file)| (0..file.hits.len()).map(move |h| (f, h)))
                    .collect();
                self.preview = Some(preview);
            }
            Done::Finished(Ok(summary), base) => {
                self.invalidate();
                self.message.push(lang.fmt(
                    "summary.done",
                    &[
                        ("files", &summary.files.to_string()),
                        ("hits", &summary.hits.to_string()),
                    ],
                ));
                match write_report(lang, &summary.report, &base) {
                    Ok(Some(path)) => self
                        .message
                        .push(lang.fmt("summary.report", &[("path", &path.display().to_string())])),
                    Ok(None) => {}
                    Err(e) => self.message.push(e.to_string()),
                }
                let shown = summary.report.items.iter().take(200);
                self.message
                    .extend(shown.map(|i| format!("{}　{}", i.path, lang.issue(&i.issue))));
            }
            Done::Finished(Err(Error::Conflicts(conflicts)), _) => {
                self.log
                    .push((logline::now(), Entry::Stopped(Error::Conflicts(Vec::new()))));
                if conflicts.iter().any(Conflict::is_blocking) {
                    self.message.push(lang.error(&Error::Conflicts(Vec::new())));
                    self.message
                        .extend(conflicts.iter().map(|c| lang.conflict(c)));
                } else {
                    self.dialog = Some(Dialog::Conflicts(conflicts));
                }
            }
            Done::Listed(Err(e))
            | Done::IpScanned(Err(e))
            | Done::Previewed(Err(e))
            | Done::Finished(Err(e), _) => {
                self.message.push(lang.error(&e));
                self.log.push((logline::now(), Entry::Stopped(e)));
            }
        }
    }

    fn rules_editor(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let mut changed = false;
        let mut remove = None;
        let width = rule_field_width(ui);
        ui.horizontal(|ui| {
            let column = |ui: &mut egui::Ui, width: f32, text: &str| {
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, 18.0), egui::Sense::hover());
                ui.painter().text(
                    rect.left_center(),
                    egui::Align2::LEFT_CENTER,
                    text,
                    egui::TextStyle::Small.resolve(ui.style()),
                    ui.visuals().weak_text_color(),
                );
            };
            column(ui, width, lang.t("gui.original"));
            column(ui, ARROW_WIDTH, "");
            column(ui, width, lang.t("gui.replacement"));
            column(ui, MODE_WIDTH, lang.t("gui.mode"));
        });
        egui::ScrollArea::vertical()
            .id_salt("rules")
            .max_height(190.0)
            .min_scrolled_height(190.0)
            .show_rows(
                ui,
                ui.spacing().interact_size.y,
                self.rules.len(),
                |ui, range| {
                    for i in range {
                        let rule = &mut self.rules[i];
                        ui.horizontal(|ui| {
                            let original = egui::TextEdit::singleline(&mut rule.original)
                                .hint_text(lang.t("gui.original"))
                                .margin(egui::Margin::symmetric(8, 6))
                                .desired_width(width);
                            changed |= ui.add(original).changed();
                            ui.add_sized(
                                [ARROW_WIDTH, 18.0],
                                egui::Label::new(egui::RichText::new("→").weak()),
                            );
                            let replacement = egui::TextEdit::singleline(&mut rule.replacement)
                                .hint_text(lang.t("gui.replacement"))
                                .margin(egui::Margin::symmetric(8, 6))
                                .desired_width(width);
                            changed |= ui.add(replacement).changed();
                            let name = |m| match m {
                                Mode::Literal => lang.t("gui.mode.literal"),
                                Mode::IgnoreCase => lang.t("gui.mode.ignore_case"),
                                Mode::Regex => lang.t("gui.mode.regex"),
                                Mode::Ip => lang.t("gui.mode.ip"),
                            };
                            egui::ComboBox::from_id_salt(("mode", i))
                                .width(MODE_WIDTH)
                                .selected_text(name(rule.mode))
                                .show_ui(ui, |ui| {
                                    for m in Mode::ALL {
                                        changed |= ui
                                            .selectable_value(&mut rule.mode, m, name(m))
                                            .changed();
                                    }
                                });
                            let cross =
                                egui::Button::new(egui::RichText::new("×").size(20.0).weak())
                                    .frame(false);
                            if ui.add_sized([REMOVE_WIDTH, 30.0], cross).clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                },
            );
        ui.horizontal(|ui| {
            let width = theme::share(ui, 3);
            if theme::button(ui, width, &format!("＋ {}", lang.t("gui.add_rule"))) {
                self.rules.push(Rule::default());
            }
            if theme::button(ui, width, lang.t("gui.import_csv"))
                && let Some(path) = pick_file()
            {
                let loaded = std::fs::read(&path)
                    .map_err(|e| Error::Io(path.clone(), e))
                    .and_then(|b| parse_csv(&b));
                match loaded {
                    Ok(rules) => {
                        self.rules = rules;
                        changed = true;
                    }
                    Err(e) => self.message = vec![lang.error(&e)],
                }
            }
            if theme::button(ui, width, lang.t("gui.export_csv"))
                && let Some(path) = save_file()
                && let Err(e) = std::fs::write(&path, to_csv(&self.active_rules()))
            {
                self.message = vec![lang.error(&Error::Io(path, e))];
            }
        });
        if let Some(i) = remove {
            self.rules.remove(i);
            changed = true;
        }
        if changed {
            self.invalidate();
        }
    }

    fn file_list(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let needle = self.filter.to_lowercase();
        let visible: Vec<usize> = (0..self.files.len())
            .filter(|&i| needle.is_empty() || self.files[i].0.to_lowercase().contains(&needle))
            .collect();
        let mut set = None;
        let mut changed = false;
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text(lang.t("gui.filter"))
                    .margin(egui::Margin::symmetric(8, 6))
                    .desired_width(field_width(ui, 2) - COUNT_WIDTH - ui.spacing().item_spacing.x),
            );
            let selected = self.files.iter().filter(|(_, on)| *on).count();
            let count = format!("{selected} / {}", self.files.len());
            ui.add_sized(
                [COUNT_WIDTH, 30.0],
                egui::Label::new(egui::RichText::new(count).weak()).truncate(),
            );
            if theme::button(ui, BUTTON_WIDTH, lang.t("gui.select_all")) {
                set = Some(true);
            }
            if theme::button(ui, BUTTON_WIDTH, lang.t("gui.select_none")) {
                set = Some(false);
            }
        });
        if let Some(on) = set {
            for &i in &visible {
                self.files[i].1 = on;
            }
            changed = true;
        }
        list_frame(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("files")
                .max_height(200.0)
                .min_scrolled_height(200.0)
                .auto_shrink([false, true])
                .show_rows(
                    ui,
                    ui.spacing().interact_size.y,
                    visible.len(),
                    |ui, range| {
                        for &i in &visible[range] {
                            let (name, on) = &mut self.files[i];
                            changed |= ui.checkbox(on, name.as_str()).changed();
                        }
                    },
                );
        });
        if changed {
            self.invalidate();
        }
    }

    fn preview_list(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let p = theme::palette(ui);
        let Some(preview) = &self.preview else {
            return;
        };
        ui.weak(lang.fmt(
            "gui.matches",
            &[
                ("hits", &self.rows.len().to_string()),
                ("excluded", &self.excluded.len().to_string()),
            ],
        ));
        for conflict in preview.conflicts.iter().take(20) {
            ui.colored_label(p.warning, format!("⚠ {}", lang.conflict(conflict)));
        }
        if self.rows.is_empty() {
            return;
        }
        list_frame(ui, |ui| {
            egui::ScrollArea::both()
                .id_salt("hits")
                .max_height(260.0)
                .min_scrolled_height(260.0)
                .auto_shrink([false, true])
                .show_rows(
                    ui,
                    ui.spacing().interact_size.y,
                    self.rows.len(),
                    |ui, range| {
                        for &(f, h) in &self.rows[range] {
                            let file = &preview.files[f];
                            let hit = &file.hits[h];
                            let key = (file.rel.clone(), hit.line, hit.column);
                            let mut apply = !self.excluded.contains(&key);
                            let font = egui::TextStyle::Body.resolve(ui.style());
                            let mut text = egui::text::LayoutJob::default();
                            let mut add = |part: &str, color, background, strike| {
                                text.append(
                                    part,
                                    0.0,
                                    egui::TextFormat {
                                        font_id: font.clone(),
                                        color,
                                        background,
                                        strikethrough: if strike {
                                            egui::Stroke::new(1.0, color)
                                        } else {
                                            egui::Stroke::NONE
                                        },
                                        ..Default::default()
                                    },
                                );
                            };
                            let none = egui::Color32::TRANSPARENT;
                            let location = format!(
                                "{}:{} · {}   ",
                                file.rel,
                                hit.line,
                                file.kind.encoding.name()
                            );
                            add(&location, p.muted, none, false);
                            add(&hit.context_before, p.text, none, false);
                            add(&hit.original, p.danger, none, apply);
                            if apply {
                                add(" ", p.text, none, false);
                                add(&hit.replacement, p.success, p.accent_soft, false);
                            }
                            add(&hit.context_after, p.text, none, false);
                            if ui.checkbox(&mut apply, text).changed() {
                                if apply {
                                    self.excluded.remove(&key);
                                } else {
                                    self.excluded.insert(key);
                                }
                            }
                        }
                    },
                );
        });
    }

    fn convert_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let ctx = ui.ctx().clone();
        theme::card(ui, lang.t("gui.section.source"), |ui| {
            let relist = path_row(
                ui,
                lang.t("gui.path"),
                &mut self.source,
                &[
                    (lang.t("gui.pick_file"), pick_file),
                    (lang.t("gui.pick_folder"), pick_folder),
                ],
            );
            field_label(ui, lang.t("gui.excluded"));
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(&mut self.excluded_names)
                    .margin(egui::Margin::symmetric(8, 6))
                    .desired_width(field_width(ui, 1));
                let edited = ui.add(edit).changed();
                if theme::button(ui, BUTTON_WIDTH, lang.t("gui.refresh")) || relist {
                    self.list(&ctx);
                } else if edited {
                    self.invalidate();
                }
            });
        });

        theme::card(ui, lang.t("gui.section.rules"), |ui| self.rules_editor(ui));

        theme::card(ui, lang.t("gui.section.ip"), |ui| self.ip_list(ui));

        theme::card(ui, lang.t("gui.section.files"), |ui| {
            if self.files.is_empty() {
                ui.weak(lang.t("gui.files_hint"));
            } else {
                self.file_list(ui);
            }
        });

        theme::card(ui, lang.t("gui.section.preview"), |ui| {
            if theme::button(ui, ui.available_width(), lang.t("gui.run_preview")) {
                self.start_preview(&ctx);
            }
            self.preview_list(ui);
        });

        theme::card(ui, lang.t("gui.section.output"), |ui| {
            ui.horizontal(|ui| {
                let width = theme::share(ui, 2);
                if theme::segment(ui, width, !self.in_place, lang.t("gui.save_elsewhere")) {
                    self.in_place = false;
                }
                if theme::segment(ui, width, self.in_place, lang.t("gui.overwrite")) {
                    self.in_place = true;
                }
            });
            if self.in_place {
                ui.checkbox(&mut self.keep_backup, lang.t("gui.keep_backup"));
            } else {
                let pick: fn() -> Option<PathBuf> = if PathBuf::from(&self.source).is_file() {
                    save_file
                } else {
                    pick_folder
                };
                path_row(
                    ui,
                    lang.t("gui.output"),
                    &mut self.output,
                    &[(lang.t("gui.browse"), pick)],
                );
                ui.checkbox(&mut self.copy_unprocessed, lang.t("gui.copy_unprocessed"));
            }
            if ui
                .checkbox(&mut self.rename, lang.t("gui.rename"))
                .changed()
            {
                self.invalidate();
            }
            path_row(
                ui,
                lang.t("gui.map"),
                &mut self.map,
                &[(lang.t("gui.browse"), save_map)],
            );
            ui.checkbox(&mut self.encrypt, lang.t("gui.encrypt"));
            if self.encrypt {
                ui.horizontal(|ui| {
                    let width = theme::share(ui, 2);
                    password_field(ui, width, &mut self.password, lang.t("gui.password"));
                    password_field(ui, width, &mut self.repeat, lang.t("gui.password_repeat"));
                });
            }
        });
    }

    /// 轉換頁尚未完成的必填項目
    fn convert_missing(&self) -> Vec<&'static str> {
        let lang = self.lang;
        let password_ok =
            !self.encrypt || (!self.password.is_empty() && self.password == self.repeat);
        [
            (self.source.trim().is_empty(), "gui.need_source"),
            (self.active_rules().is_empty(), "gui.need_rules"),
            (
                !self.in_place && self.output.trim().is_empty(),
                "gui.need_output",
            ),
            (self.map.trim().is_empty(), "gui.need_map"),
            (!password_ok, "gui.need_password"),
        ]
        .into_iter()
        .filter(|(missing, _)| *missing)
        .map(|(_, key)| lang.lookup(key).unwrap_or(key))
        .collect()
    }

    fn restore_encrypted(&self) -> bool {
        mapfile::is_encrypted(&PathBuf::from(self.restore_map.trim())).unwrap_or(false)
    }

    fn restore_missing(&self) -> Vec<&'static str> {
        let lang = self.lang;
        [
            (self.restore_map.trim().is_empty(), "gui.need_map"),
            (self.target.trim().is_empty(), "gui.need_target"),
            (
                !self.restore_in_place && self.restore_output.trim().is_empty(),
                "gui.need_output",
            ),
            (
                self.restore_password.is_empty() && self.restore_encrypted(),
                "gui.need_map_password",
            ),
        ]
        .into_iter()
        .filter(|(missing, _)| *missing)
        .map(|(_, key)| lang.lookup(key).unwrap_or(key))
        .collect()
    }

    fn restore_tab(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        theme::card(ui, lang.t("gui.section.restore_source"), |ui| {
            path_row(
                ui,
                lang.t("gui.map"),
                &mut self.restore_map,
                &[(lang.t("gui.browse"), open_map)],
            );
            if self.restore_encrypted() {
                let width = ui.available_width();
                password_field(
                    ui,
                    width,
                    &mut self.restore_password,
                    lang.t("gui.password"),
                );
            }
            path_row(
                ui,
                lang.t("gui.target"),
                &mut self.target,
                &[
                    (lang.t("gui.pick_file"), pick_file),
                    (lang.t("gui.pick_folder"), pick_folder),
                ],
            );
        });
        theme::card(ui, lang.t("gui.section.output"), |ui| {
            ui.horizontal(|ui| {
                let width = theme::share(ui, 2);
                if theme::segment(
                    ui,
                    width,
                    !self.restore_in_place,
                    lang.t("gui.save_elsewhere"),
                ) {
                    self.restore_in_place = false;
                }
                if theme::segment(ui, width, self.restore_in_place, lang.t("gui.overwrite")) {
                    self.restore_in_place = true;
                }
            });
            if self.restore_in_place {
                ui.checkbox(&mut self.restore_keep_backup, lang.t("gui.keep_backup"));
            } else {
                let pick: fn() -> Option<PathBuf> = if PathBuf::from(&self.target).is_file() {
                    save_file
                } else {
                    pick_folder
                };
                path_row(
                    ui,
                    lang.t("gui.output"),
                    &mut self.restore_output,
                    &[(lang.t("gui.browse"), pick)],
                );
            }
        });
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let p = theme::palette(ui);
        ui.horizontal(|ui| {
            // 標題與版本號排成同一段文字，版本號才能貼齊標題底部
            let mut title = egui::text::LayoutJob::default();
            for (text, style, color, space) in [
                (lang.t("gui.title"), egui::TextStyle::Heading, p.text, 0.0),
                (VERSION, egui::TextStyle::Small, p.muted, 8.0),
            ] {
                let format = egui::TextFormat {
                    font_id: style.resolve(ui.style()),
                    color,
                    valign: egui::Align::BOTTOM,
                    ..Default::default()
                };
                title.append(text, space, format);
            }
            ui.label(title);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let open = self.draft.is_some();
                if theme::segment(ui, 90.0, open, lang.t("gui.options")) {
                    let mut draft = self.settings.clone();
                    // 清單顯示目前使用中的語言；未更動時仍保留原設定值
                    draft.language = lang.code().to_string();
                    self.draft = Some(draft);
                    self.confirm_remove = false;
                    self.removal_note.clear();
                }
                self.mode_menu(ui);
            });
        });
    }

    /// 選擇轉換或還原模式
    fn mode_menu(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let name = |tab| match tab {
            Tab::Convert => lang.t("gui.tab.convert"),
            Tab::Restore => lang.t("gui.tab.restore"),
        };
        let previous = self.tab;
        egui::ComboBox::from_id_salt("mode")
            .width(90.0)
            .selected_text(name(self.tab))
            .show_ui(ui, |ui| {
                for tab in [Tab::Convert, Tab::Restore] {
                    ui.selectable_value(&mut self.tab, tab, name(tab));
                }
            })
            .response
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        if self.tab != previous {
            self.show_missing = false;
        }
    }

    /// 固定在底部的主要操作列
    fn action_bar(&mut self, ui: &mut egui::Ui) {
        let lang = self.lang;
        let ctx = ui.ctx().clone();
        if let Some(task) = &self.task {
            let (done, total, name) = task.progress();
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(lang.t("gui.working"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(lang.t("gui.cancel")).clicked() {
                        task.cancel();
                    }
                });
            });
            if total > 0 {
                ui.add(
                    egui::ProgressBar::new(done as f32 / total as f32)
                        .desired_height(8.0)
                        .corner_radius(4.0),
                );
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("{done} / {total}  {name}"))
                            .small()
                            .weak(),
                    )
                    .truncate(),
                );
            }
            return;
        }
        let missing = match self.tab {
            Tab::Convert => self.convert_missing(),
            Tab::Restore => self.restore_missing(),
        };
        if missing.is_empty() {
            self.show_missing = false;
        }
        ui.horizontal(|ui| {
            let p = theme::palette(ui);
            if missing.is_empty() {
                ui.colored_label(p.success, lang.t("gui.ready"));
            } else if self.show_missing {
                let text = lang.fmt("gui.need", &[("items", &missing.join(" · "))]);
                egui::Frame::new()
                    .stroke(egui::Stroke::new(1.0, p.danger))
                    .fill(p.danger.gamma_multiply(0.12))
                    .corner_radius(8.0)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        // 保留右側主要按鈕的空間
                        ui.set_max_width((ui.available_width() - 160.0).max(120.0));
                        ui.label(
                            egui::RichText::new(format!("⚠ {text}"))
                                .color(p.danger)
                                .strong(),
                        );
                    });
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let key = match self.tab {
                    Tab::Convert => "gui.convert",
                    Tab::Restore => "gui.restore",
                };
                let text = lang.lookup(key).unwrap_or(key);
                if !theme::primary(ui, true, text) {
                    return;
                }
                if !missing.is_empty() {
                    self.show_missing = true;
                    return;
                }
                match self.tab {
                    Tab::Convert if self.in_place => self.dialog = Some(Dialog::Overwrite),
                    Tab::Convert => self.start_convert(&ctx, false),
                    Tab::Restore if self.restore_in_place => self.dialog = Some(Dialog::Restore),
                    Tab::Restore => self.start_restore(&ctx),
                }
            });
        });
    }

    fn results(&mut self, ui: &mut egui::Ui) {
        if self.message.is_empty() {
            return;
        }
        let lang = self.lang;
        let mut dismiss = false;
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(lang.t("gui.results")).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                dismiss = ui.button(lang.t("gui.dismiss")).clicked();
            });
        });
        egui::ScrollArea::vertical()
            .id_salt("message")
            .max_height(120.0)
            .min_scrolled_height(120.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for line in &self.message {
                    ui.label(line);
                }
            });
        ui.separator();
        if dismiss {
            self.message.clear();
        }
    }

    fn options_window(&mut self, ctx: &egui::Context) {
        let open = self.draft.is_some() && self.closing.is_none();
        // 關閉時也要每幀呼叫，下次開啟才會從透明開始淡入
        let opacity = ctx.animate_bool_with_time(egui::Id::unique("options_fade"), open, FADE);
        if let Some(apply) = self.closing
            && opacity <= 0.0
        {
            self.closing = None;
            if apply {
                self.apply_options();
            } else {
                self.draft = None;
            }
        }
        let Some(draft) = &mut self.draft else {
            return;
        };
        let lang = self.lang;
        let config_file = self.store.path().map_or_else(
            || lang.t("gui.config_none").to_string(),
            |path| path.display().to_string(),
        );
        let mut answer = None;
        let files = self.store.files();
        let mut remove = false;
        let id = egui::Id::unique("options");
        let frame = theme::dialog_frame(&ctx.global_style().visuals);
        let modal = egui::Modal::new(id)
            .area(egui::Modal::default_area(id).fade_in(false))
            .backdrop_color(egui::Color32::from_black_alpha((100.0 * opacity) as u8))
            .frame(frame.multiply_with_opacity(opacity));
        let modal = modal.show(ctx, |ui| {
            ui.multiply_opacity(opacity);
            ui.set_width(420.0);
            let p = theme::palette(ui);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(lang.t("gui.options"))
                        .heading()
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::close_button(ui, lang.t("gui.cancel")) {
                        answer = Some(false);
                    }
                });
            });
            ui.add_space(8.0);
            egui::Frame::new()
                .fill(p.field)
                .stroke(egui::Stroke::new(1.0, p.border))
                .corner_radius(12)
                .inner_margin(egui::Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    theme::setting(
                        ui,
                        lang.t("gui.language"),
                        lang.t("gui.language_hint"),
                        |ui| {
                            let selected = Lang::from_code(&draft.language).unwrap_or(lang);
                            egui::ComboBox::from_id_salt("lang")
                                .width(ui.available_width())
                                .selected_text(selected.name())
                                .show_ui(ui, |ui| {
                                    for l in Lang::all() {
                                        let code = l.code().to_string();
                                        ui.selectable_value(&mut draft.language, code, l.name());
                                    }
                                });
                        },
                    );
                    ui.separator();
                    theme::setting(
                        ui,
                        lang.t("gui.show_log"),
                        lang.t("gui.show_log_hint"),
                        |ui| theme::toggle(ui, &mut draft.show_log, lang.t("gui.show_log")),
                    );
                    ui.separator();
                    theme::setting(ui, lang.t("gui.config_file"), &config_file, |ui| {
                        let button = egui::Button::new(lang.t("gui.remove_config"));
                        let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
                        let enabled = !files.is_empty() && !self.confirm_remove;
                        if ui
                            .add_enabled_ui(enabled, |ui| ui.add_sized(size, button))
                            .inner
                            .clicked()
                        {
                            self.confirm_remove = true;
                        }
                    });
                    if self.confirm_remove {
                        ui.add_space(4.0);
                        ui.colored_label(p.danger, lang.t("gui.remove_confirm"));
                        for path in &files {
                            let text = egui::RichText::new(path.display().to_string()).small();
                            ui.add(egui::Label::new(text).wrap());
                        }
                        ui.horizontal(|ui| {
                            let width = theme::share(ui, 2);
                            if theme::button(ui, width, lang.t("gui.cancel")) {
                                self.confirm_remove = false;
                            }
                            let text = egui::RichText::new(lang.t("gui.remove_ok")).color(p.danger);
                            let height = ui.spacing().interact_size.y;
                            remove = ui
                                .add_sized([width, height], egui::Button::new(text))
                                .clicked();
                        });
                    } else {
                        for line in &self.removal_note {
                            ui.add(egui::Label::new(egui::RichText::new(line).small()).wrap());
                        }
                    }
                });
            ui.add_space(8.0);
            field_label(ui, lang.t("gui.about"));
            egui::Frame::new()
                .fill(p.field)
                .stroke(egui::Stroke::new(1.0, p.border))
                .corner_radius(12)
                .inner_margin(egui::Margin::symmetric(16, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(egui::RichText::new(lang.t("gui.title")).strong());
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(lang.t("gui.version"))
                                .small()
                                .color(p.muted),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(egui::RichText::new(VERSION).small());
                        });
                    });
                });
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                let size = egui::vec2(140.0, 36.0);
                let gap = ui.spacing().item_spacing.x;
                ui.add_space((ui.available_width() - size.x * 2.0 - gap).max(0.0));
                if ui
                    .add_sized(size, egui::Button::new(lang.t("gui.cancel")))
                    .clicked()
                {
                    answer = Some(false);
                }
                if theme::primary(ui, true, lang.t("gui.ok")) {
                    answer = Some(true);
                }
            });
        });
        // 按 Esc 或點視窗外視為取消
        let answer = answer.or(modal.should_close().then_some(false));
        if remove && self.closing.is_none() {
            self.remove_config();
            ctx.request_repaint();
        }
        if self.closing.is_none() && answer.is_some() {
            self.closing = answer;
            ctx.request_repaint();
        }
    }

    /// 移除設定檔並回到預設設定；不立即重建，下次啟動或變更選項時才建立
    fn remove_config(&mut self) {
        let removal = self.store.remove();
        self.confirm_remove = false;
        // 仍有刪不掉的檔案時，沿用其內容
        self.settings = self.store.read_existing().config;
        self.lang = self.settings.lang(sys_locale::get_locale().as_deref());
        let lang = self.lang;
        let mut draft = self.settings.clone();
        draft.language = lang.code().to_string();
        self.draft = Some(draft);
        self.removal_note = removal
            .failed
            .iter()
            .map(|(path, why)| {
                let path = path.display().to_string();
                let args = [("path", path.as_str()), ("why", why.as_str())];
                lang.fmt("config.not_removed", &args)
            })
            .collect();
        if removal.failed.is_empty() {
            self.removal_note = vec![lang.t("gui.removed").to_string()];
        }
    }

    fn apply_options(&mut self) {
        let Some(mut draft) = self.draft.take() else {
            return;
        };
        match Lang::from_code(&draft.language) {
            // 語言沒有更動時保留原值，避免把 auto 改寫成固定語言
            Some(chosen) if chosen != self.lang => self.lang = chosen,
            _ => draft.language.clone_from(&self.settings.language),
        }
        if draft != self.settings {
            self.settings = draft;
            self.save_settings();
        }
    }

    fn entry_text(&self, (time, entry): &(String, Entry)) -> String {
        let lang = self.lang;
        let (level, text) = match entry {
            Entry::Event(event) => (Level::from(event), lang.event(event)),
            Entry::Finished => (Level::Info, lang.t("log.finished").to_string()),
            Entry::Stopped(e) => (
                Level::Error,
                lang.fmt("log.stopped", &[("why", &lang.error(e))]),
            ),
        };
        logline::format(time, level, &text)
    }

    fn save_log(&mut self) {
        let Some(path) = save_file() else {
            return;
        };
        let folders: Vec<&std::path::Path> =
            self.log_forbidden.iter().map(PathBuf::as_path).collect();
        let text: String = self
            .log
            .iter()
            .map(|entry| self.entry_text(entry) + "\n")
            .collect();
        let saved = job::check_plan_location(&path, &folders)
            .and_then(|()| std::fs::write(&path, text).map_err(|e| Error::Io(path.clone(), e)));
        if let Err(e) = saved {
            self.message = vec![self.lang.error(&e)];
        }
    }

    fn log_view(&mut self, ui: &mut egui::Ui) {
        if !self.settings.show_log {
            return;
        }
        let lang = self.lang;
        let (mut save, mut clear) = (false, false);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(lang.t("gui.log")).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                clear = theme::button(ui, BUTTON_WIDTH, lang.t("gui.clear"));
                save = theme::button(ui, BUTTON_WIDTH, lang.t("gui.log_save"));
            });
        });
        list_frame(ui, |ui| {
            ui.set_width(ui.available_width());
            let height = ui.text_style_height(&egui::TextStyle::Small);
            egui::ScrollArea::vertical()
                .id_salt("log")
                .max_height(120.0)
                .min_scrolled_height(120.0)
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show_rows(ui, height, self.log.len().max(1), |ui, range| {
                    if self.log.is_empty() {
                        ui.label(egui::RichText::new(lang.t("gui.log_empty")).small().weak());
                        return;
                    }
                    for entry in &self.log[range] {
                        let text = egui::RichText::new(self.entry_text(entry)).small();
                        ui.add(egui::Label::new(text).truncate());
                    }
                });
        });
        ui.separator();
        if clear {
            self.log.clear();
        }
        if save && !self.log.is_empty() {
            self.save_log();
        }
    }

    fn dialogs(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &self.dialog else {
            return;
        };
        let lang = self.lang;
        let mut answer = None;
        egui::Modal::new(egui::Id::unique("confirm")).show(ctx, |ui| {
            ui.set_width(420.0);
            let title = match dialog {
                Dialog::Overwrite => lang.t("gui.confirm_overwrite"),
                Dialog::Restore => lang.t("gui.confirm_restore"),
                Dialog::Conflicts(_) => lang.t("gui.confirm_conflicts"),
            };
            ui.add_space(4.0);
            ui.label(egui::RichText::new(title).heading().strong());
            if let Dialog::Conflicts(conflicts) = dialog {
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .min_scrolled_height(260.0)
                    .show(ui, |ui| {
                        for c in conflicts.iter().take(200) {
                            ui.label(lang.conflict(c));
                        }
                    });
            }
            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::primary(ui, true, lang.t("gui.continue")) {
                    answer = Some(true);
                }
                let cancel = egui::Button::new(lang.t("gui.cancel")).min_size([90.0, 36.0].into());
                if ui.add(cancel).clicked() {
                    answer = Some(false);
                }
            });
        });
        let Some(yes) = answer else {
            return;
        };
        match self.dialog.take() {
            Some(Dialog::Overwrite) if yes => self.start_convert(ctx, false),
            Some(Dialog::Conflicts(_)) if yes => self.start_convert(ctx, true),
            Some(Dialog::Restore) if yes => self.start_restore(ctx),
            _ => {}
        }
    }
}

/// 可捲動清單的外框
fn list_frame(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let p = theme::palette(ui);
    egui::Frame::new()
        .fill(p.field)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(8.0)
        .inner_margin(10.0)
        .show(ui, add);
}

fn bar_frame(ui: &egui::Ui) -> egui::Frame {
    egui::Frame::new()
        .fill(theme::palette(ui).surface)
        .inner_margin(egui::Margin::symmetric(20, 12))
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let focused = ui.input(|i| i.focused);
        if self.focused != Some(focused) {
            self.focused = Some(focused);
            scroll::apply(ui);
        }
        self.receive();
        egui::Panel::top("header")
            .frame(bar_frame(ui))
            .show(ui, |ui| self.header(ui));
        egui::Panel::bottom("actions")
            .frame(bar_frame(ui))
            .show(ui, |ui| {
                theme::column(ui, |ui| {
                    self.log_view(ui);
                    self.results(ui);
                    self.action_bar(ui);
                });
            });
        let background = theme::palette(ui).background;
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(background).inner_margin(16.0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("main")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::column(ui, |ui| {
                            // 作業進行中停用操作
                            if self.task.is_some() {
                                ui.disable();
                            }
                            match self.tab {
                                Tab::Convert => self.convert_tab(ui),
                                Tab::Restore => self.restore_tab(ui),
                            }
                        });
                    });
            });
        let ctx = ui.ctx().clone();
        self.options_window(&ctx);
        self.dialogs(&ctx);
    }
}
