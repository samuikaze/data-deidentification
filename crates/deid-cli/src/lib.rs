//! 命令列介面

use std::ffi::OsString;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use clap::error::{ContextKind, ErrorKind};
use clap::{Arg, ArgAction, Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use deid_core::config::{self, Config};
use deid_core::i18n::{Lang, catalog, write_report};
use deid_core::ip;
use deid_core::job::{self, ConvertOptions, Event, Output, Progress, ScanOptions, Summary};
use deid_core::logline::{self, Level};
use deid_core::matcher::Matcher;
use deid_core::restore::{RestoreOptions, restore};
use deid_core::rules::{self, Rule, parse_csv};
use deid_core::{Error, mapfile, plan};

const EXIT_ERROR: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_CONFLICT: u8 = 3;
const EXIT_PARTIAL: u8 = 4;

#[derive(Parser)]
#[command(name = "deid-cli", version)]
struct Cli {
    #[arg(long, global = true)]
    lang: Option<String>,
    #[arg(long, global = true)]
    log: bool,
    #[arg(short, long, global = true)]
    quiet: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Preview {
        source: PathBuf,
        #[arg(long)]
        table: PathBuf,
        #[arg(long)]
        plan: PathBuf,
        #[arg(long)]
        rename: bool,
        #[command(flatten)]
        filter: Filter,
    },
    Convert {
        source: PathBuf,
        #[command(flatten)]
        run: Run,
    },
    Apply {
        plan: PathBuf,
        source: PathBuf,
        #[command(flatten)]
        run: Run,
    },
    Restore {
        target: PathBuf,
        #[arg(long)]
        map: PathBuf,
        #[command(flatten)]
        dest: Destination,
        #[arg(long)]
        password_stdin: bool,
    },
    ScanIp {
        source: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long)]
        table: Option<PathBuf>,
        #[command(flatten)]
        filter: Filter,
    },
    RemoveConfig {
        #[arg(long = "yes")]
        confirm: bool,
    },
}

#[derive(Args)]
struct Filter {
    #[arg(long)]
    include: Vec<regex::Regex>,
    #[arg(long)]
    exclude: Vec<regex::Regex>,
    #[arg(long)]
    exclude_dir: Vec<String>,
    #[arg(long)]
    no_default_excludes: bool,
}

#[derive(Args)]
#[group(skip)]
struct Destination {
    #[arg(
        long,
        required_unless_present = "in_place",
        conflicts_with = "in_place"
    )]
    output: Option<PathBuf>,
    #[arg(long, requires = "yes")]
    in_place: bool,
    #[arg(long)]
    yes: bool,
    #[arg(long)]
    keep_backup: bool,
}

#[derive(Args)]
struct Run {
    #[arg(long)]
    table: PathBuf,
    #[arg(long)]
    map: PathBuf,
    #[command(flatten)]
    dest: Destination,
    #[command(flatten)]
    filter: Filter,
    #[arg(long)]
    rename: bool,
    #[arg(long)]
    copy_unprocessed: bool,
    #[arg(long)]
    allow_conflicts: bool,
    #[arg(long)]
    encrypt: bool,
    #[arg(long)]
    password_stdin: bool,
}

/// 自行排版各區段標題，clap 內建標題會附加冒號
fn template(lang: Lang, command: &clap::Command) -> String {
    let mut text = "{about-with-newline}\n{usage}".to_string();
    let sections = [
        (
            command.has_subcommands(),
            "cli.heading.commands",
            "{subcommands}",
        ),
        (
            command.get_positionals().next().is_some(),
            "cli.heading.arguments",
            "{positionals}",
        ),
        (true, "cli.heading.options", "{options}"),
    ];
    for (present, key, body) in sections {
        if present {
            let heading = lang.lookup(key).unwrap_or(key);
            text.push_str(&format!("\n\n{heading}\n{body}"));
        }
    }
    text
}

/// 套用語言檔到單一命令的說明文字
fn translate(lang: Lang, command: clap::Command) -> clap::Command {
    let name = command.get_name().to_string();
    let command = command.mut_args(|arg| match lang.lookup(&format!("help.{}", arg.get_id())) {
        Some(text) => arg.help(text),
        None => arg,
    });
    let layout = template(lang, &command);
    let command = command
        .help_template(layout)
        .subcommand_value_name(lang.t("cli.command_token"));
    match lang.lookup(&format!("help.{name}")) {
        Some(text) => command.about(text),
        None => command,
    }
}

/// 以翻譯後的標籤改寫用法列
fn usage(lang: Lang, built: &mut clap::Command) -> String {
    let rendered = built.render_usage().to_string();
    let body = rendered.strip_prefix("Usage: ").unwrap_or(&rendered);
    let body = body
        .replace("[OPTIONS]", lang.t("cli.options_token"))
        .replace("<COMMAND>", lang.t("cli.command_token"));
    format!("{} {body}", lang.t("cli.usage"))
}

fn localized(lang: Lang) -> clap::Command {
    // clap 內建的 help 與 version 無法翻譯，改為自行定義
    let base = Cli::command()
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .arg(
            Arg::new("help")
                .short('h')
                .long("help")
                .global(true)
                .action(ArgAction::Help),
        )
        .arg(
            Arg::new("version")
                .short('V')
                .long("version")
                .action(ArgAction::Version),
        );
    let mut built = base.clone();
    built.build();
    let root_usage = usage(lang, &mut built);
    let command = translate(lang, base)
        .about(format!(
            "{} v{}",
            lang.t("cli.about"),
            env!("CARGO_PKG_VERSION")
        ))
        .override_usage(root_usage.clone())
        .mut_subcommands(|sub| {
            let text = built
                .find_subcommand_mut(sub.get_name())
                .map(|s| usage(lang, s));
            let sub = translate(lang, sub);
            match text {
                Some(text) => sub.override_usage(text),
                None => sub,
            }
        });
    // 全域參數要到 build 才會進入子命令，需在之後再翻譯一次
    let mut command = command;
    command.build();
    let names: Vec<String> = command
        .get_subcommands()
        .map(|s| s.get_name().to_string())
        .collect();
    names.iter().fold(command, |command, name| {
        command.mut_subcommand(name, |sub| translate(lang, sub))
    })
}

/// clap 的參數錯誤依類型翻譯
fn parse_error(lang: Lang, error: &clap::Error) -> String {
    let get = |kind| error.get(kind).map(ToString::to_string).unwrap_or_default();
    let arg = get(ContextKind::InvalidArg);
    let value = get(ContextKind::InvalidValue);
    let why = match error.kind() {
        ErrorKind::MissingRequiredArgument => {
            lang.fmt("cli.err.missing_argument", &[("arg", &arg)])
        }
        ErrorKind::UnknownArgument => lang.fmt("cli.err.unknown_argument", &[("arg", &arg)]),
        ErrorKind::InvalidValue if value.is_empty() => {
            lang.fmt("cli.err.no_value", &[("arg", &arg)])
        }
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            lang.fmt("cli.err.invalid_value", &[("arg", &arg), ("value", &value)])
        }
        ErrorKind::ArgumentConflict => lang.fmt(
            "cli.err.argument_conflict",
            &[("arg", &arg), ("other", &get(ContextKind::PriorArg))],
        ),
        ErrorKind::InvalidSubcommand => lang.fmt(
            "cli.err.invalid_command",
            &[("arg", &get(ContextKind::InvalidSubcommand))],
        ),
        ErrorKind::MissingSubcommand => lang.t("cli.err.missing_command").to_string(),
        other => lang.fmt("cli.err.other", &[("why", &format!("{other:?}"))]),
    };
    format!(
        "{}\n{}",
        lang.fmt("cli.error", &[("why", &why)]),
        lang.t("cli.err.try_help")
    )
}

/// `--lang` 指定的代碼優先（不寫入設定），否則依設定檔
fn select_lang(args: &[OsString], config: &Config) -> Result<Lang, String> {
    let explicit = args.iter().enumerate().find_map(|(i, a)| {
        let a = a.to_str()?;
        match a.strip_prefix("--lang=") {
            Some(v) => Some(v.to_string()),
            None if a == "--lang" => args.get(i + 1)?.to_str().map(String::from),
            None => None,
        }
    });
    let configured = config.lang(sys_locale::get_locale().as_deref());
    match explicit {
        None => Ok(configured),
        Some(code) => Lang::from_code(&code).ok_or_else(|| {
            let available: Vec<_> = Lang::all().map(Lang::code).collect();
            configured.fmt(
                "cli.unknown_lang",
                &[("code", &code), ("available", &available.join(", "))],
            )
        }),
    }
}

enum Failure {
    Core(Error),
    Message(String),
}

impl From<Error> for Failure {
    fn from(e: Error) -> Self {
        Self::Core(e)
    }
}

type CliResult = Result<u8, Failure>;

fn read(path: &Path) -> Result<Vec<u8>, Failure> {
    std::fs::read(path).map_err(|e| Error::Io(path.to_path_buf(), e).into())
}

fn load_rules(path: &Path) -> Result<Vec<Rule>, Failure> {
    Ok(parse_csv(&read(path)?)?)
}

fn scan_options(source: &Path, filter: &Filter) -> ScanOptions {
    let mut options = ScanOptions::new(source);
    options.include.clone_from(&filter.include);
    options.exclude.clone_from(&filter.exclude);
    if filter.no_default_excludes {
        options.excluded_dirs.clear();
    }
    options
        .excluded_dirs
        .extend(filter.exclude_dir.iter().cloned());
    options
}

fn password(lang: Lang, stdin: bool, confirm: bool) -> Result<String, Failure> {
    let fail = |e: std::io::Error| Failure::Message(e.to_string());
    let password = if stdin {
        let mut line = String::new();
        std::io::stdin().lock().read_line(&mut line).map_err(fail)?;
        line.trim_end_matches(['\r', '\n']).to_string()
    } else {
        let first = rpassword::prompt_password(lang.t("cli.password")).map_err(fail)?;
        if confirm {
            let again = rpassword::prompt_password(lang.t("cli.password_repeat")).map_err(fail)?;
            if again != first {
                return Err(Failure::Message(lang.t("cli.password_mismatch").into()));
            }
        }
        first
    };
    if password.is_empty() {
        return Err(Failure::Message(lang.t("cli.password_empty").into()));
    }
    Ok(password)
}

/// 安靜模式只保留錯誤訊息與結束代碼
static QUIET: AtomicBool = AtomicBool::new(false);

fn quiet() -> bool {
    QUIET.load(Ordering::Relaxed)
}

/// `log` 有值時，將日誌逐行寫到標準錯誤輸出
fn with_progress<T>(log: Option<Lang>, f: impl FnOnce(&Progress) -> T) -> T {
    let cancel = AtomicBool::new(false);
    let interactive = std::io::stderr().is_terminal() && !quiet();
    let clear = move || {
        if interactive {
            eprint!("\r\x1b[2K");
        }
    };
    let show = move |done: usize, total: usize, name: &str| {
        if interactive {
            clear();
            eprint!("[{}/{total}] {name}", done + 1);
            let _ = std::io::stderr().flush();
        }
    };
    let record = move |event: Event| {
        if let Some(lang) = log {
            clear();
            let line = logline::format(&logline::now(), Level::from(&event), &lang.event(&event));
            eprintln!("{line}");
        }
    };
    let result = f(&Progress {
        on_file: &show,
        on_event: &record,
        cancel: &cancel,
    });
    clear();
    result
}

fn finish(lang: Lang, summary: &Summary, map: &Path) -> CliResult {
    if !quiet() {
        println!(
            "{}",
            lang.fmt(
                "summary.done",
                &[
                    ("files", &summary.files.to_string()),
                    ("hits", &summary.hits.to_string()),
                ],
            )
        );
    }
    let written =
        write_report(lang, &summary.report, map).map_err(|e| Failure::Message(e.to_string()))?;
    if let Some(path) = written
        && !quiet()
    {
        println!(
            "{}",
            lang.fmt("summary.report", &[("path", &path.display().to_string())])
        );
    }
    Ok(if summary.report.has_failures() {
        EXIT_PARTIAL
    } else {
        0
    })
}

fn convert(
    lang: Lang,
    log: Option<Lang>,
    source: &Path,
    run: Run,
    hit_list: Option<&Path>,
) -> CliResult {
    let rules = load_rules(&run.table)?;
    let output = match &run.dest.output {
        Some(path) => Output::To(path.clone()),
        None => Output::InPlace,
    };
    let mut options = ConvertOptions::new(output, &run.map);
    options.keep_backup = run.dest.keep_backup;
    options.rename = run.rename;
    options.copy_unprocessed = run.copy_unprocessed;
    options.allow_conflicts = run.allow_conflicts;
    if let Some(path) = hit_list {
        let mut folders = vec![source];
        folders.extend(run.dest.output.as_deref());
        job::check_plan_location(path, &folders)?;
        let loaded = plan::parse(&read(path)?)?;
        options.excluded = loaded.excluded;
        options.expected = Some(loaded.expected);
    }
    if run.encrypt {
        options.password = Some(password(lang, run.password_stdin, true)?);
    }
    let scan = scan_options(source, &run.filter);
    let summary = with_progress(log, |p| job::convert(&scan, &rules, &options, p))?;
    finish(lang, &summary, &run.map)
}

/// 寫出含 IP 規則的字詞轉換表，刪除資料列即代表不處理該位址
fn scan_ip(
    lang: Lang,
    log: Option<Lang>,
    source: &Path,
    output: &Path,
    table: Option<&Path>,
    filter: &Filter,
) -> CliResult {
    let mut rules = match table {
        Some(path) => load_rules(path)?,
        None => Vec::new(),
    };
    job::check_plan_location(output, &[source])?;
    if output.exists() {
        return Err(Error::Exists(output.to_path_buf()).into());
    }
    let options = scan_options(source, filter);
    let (found, report) = with_progress(log, |p| {
        let scan = job::scan(&options, p)?;
        ip::scan(&scan, p)
    })?;
    for (address, replacement) in found.iter().zip(ip::suggest(&found)) {
        let listed = rules.iter().any(|r| r.original == address.address);
        if !address.is_special() && !listed {
            rules.push(ip::rule(&address.address, &replacement));
        }
    }
    std::fs::write(output, rules::to_csv(&rules))
        .map_err(|e| Error::Io(output.to_path_buf(), e))?;
    if !quiet() {
        for f in &found {
            let key = if f.is_special() {
                "cli.ip_special"
            } else {
                "cli.ip_row"
            };
            let (hits, files) = (f.hits.to_string(), f.files.to_string());
            let args = [
                ("address", f.address.as_str()),
                ("hits", hits.as_str()),
                ("files", files.as_str()),
            ];
            println!("{}", lang.fmt(key, &args));
        }
        print!("{}", lang.report(&report));
        let path = output.display().to_string();
        let count = found.len().to_string();
        let args = [("count", count.as_str()), ("path", path.as_str())];
        println!("{}", lang.fmt("cli.ip_written", &args));
    }
    Ok(if report.has_failures() {
        EXIT_PARTIAL
    } else {
        0
    })
}

fn remove_config(lang: Lang, store: &mut config::Store, confirm: bool) -> CliResult {
    let files = store.files();
    if files.is_empty() {
        if !quiet() {
            println!("{}", lang.t("cli.no_config"));
        }
        return Ok(0);
    }
    if !confirm {
        for path in files.iter().filter(|_| !quiet()) {
            println!("{}", path.display());
        }
        eprintln!("{}", lang.t("cli.confirm_remove"));
        return Ok(EXIT_USAGE);
    }
    let removal = store.remove();
    for path in removal.removed.iter().filter(|_| !quiet()) {
        let path = path.display().to_string();
        println!("{}", lang.fmt("cli.removed", &[("path", &path)]));
    }
    for (path, why) in &removal.failed {
        let path = path.display().to_string();
        let args = [("path", path.as_str()), ("why", why.as_str())];
        eprintln!("{}", lang.fmt("config.not_removed", &args));
    }
    Ok(if removal.failed.is_empty() {
        0
    } else {
        EXIT_ERROR
    })
}

fn execute(lang: Lang, log: Option<Lang>, command: Command) -> CliResult {
    match command {
        Command::RemoveConfig { .. } => unreachable!("handled before execute"),
        Command::Preview {
            source,
            table,
            plan: out,
            rename,
            filter,
        } => {
            let matcher = Matcher::new(&load_rules(&table)?)?;
            job::check_plan_location(&out, &[&source])?;
            if out.exists() {
                return Err(Error::Exists(out).into());
            }
            let options = scan_options(&source, &filter);
            let preview = with_progress(log, |p| {
                let scan = job::scan(&options, p)?;
                job::preview(&scan, &matcher, &Default::default(), rename, p)
            })?;
            std::fs::write(&out, plan::to_csv(&preview)).map_err(|e| Error::Io(out.clone(), e))?;
            for file in preview
                .files
                .iter()
                .filter(|f| !f.hits.is_empty() && !quiet())
            {
                println!(
                    "{}\t{}\t{}",
                    file.rel,
                    file.kind.encoding.name(),
                    file.hits.len()
                );
            }
            if !quiet() {
                print!("{}", lang.report(&preview.report));
            }
            for c in &preview.conflicts {
                eprintln!("{}", lang.conflict(c));
            }
            Ok(if preview.conflicts.is_empty() {
                0
            } else {
                EXIT_CONFLICT
            })
        }
        Command::ScanIp {
            source,
            output,
            table,
            filter,
        } => scan_ip(lang, log, &source, &output, table.as_deref(), &filter),
        Command::Convert { source, run } => convert(lang, log, &source, run, None),
        Command::Apply { plan, source, run } => convert(lang, log, &source, run, Some(&plan)),
        Command::Restore {
            target,
            map,
            dest,
            password_stdin,
        } => {
            let password = if mapfile::is_encrypted(&map)? {
                Some(password(lang, password_stdin, false)?)
            } else {
                None
            };
            let options = RestoreOptions {
                target,
                map: map.clone(),
                password,
                output: dest.output.map_or(Output::InPlace, Output::To),
                keep_backup: dest.keep_backup,
            };
            let summary = with_progress(log, |p| restore(&options, p))?;
            // 不覆蓋轉換時的作業報告
            let mut report_base = map.into_os_string();
            report_base.push(".restore");
            finish(lang, &summary, Path::new(&report_base))
        }
    }
}

pub fn run(args: Vec<OsString>) -> ExitCode {
    // 前後各空一行；寫到標準錯誤輸出，避免混入可導向檔案的內容
    // 解析參數前就要決定是否空行，因此先行掃描
    let silent = args.iter().skip(1).any(|a| a == "-q" || a == "--quiet");
    QUIET.store(silent, Ordering::Relaxed);
    if !silent {
        eprintln!();
    }
    let code = dispatch(args);
    let _ = std::io::stdout().flush();
    if !silent {
        eprintln!();
    }
    code
}

fn dispatch(args: Vec<OsString>) -> ExitCode {
    for warning in &catalog().warnings {
        eprintln!("{warning}");
    }
    let mut store = config::Store::discover();
    let mut loaded = store.read_existing();
    let lang = match select_lang(&args, &loaded.config) {
        Ok(lang) => lang,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::from(EXIT_ERROR);
        }
    };
    if let Some(why) = &loaded.problem {
        eprintln!("{}", lang.fmt("config.invalid", &[("why", why)]));
    }
    let parsed = localized(lang)
        .try_get_matches_from(args)
        .and_then(|m| Cli::from_arg_matches(&m));
    // 移除設定檔時不可先建立預設檔
    let removing =
        matches!(&parsed, Ok(cli) if matches!(cli.command, Command::RemoveConfig { .. }));
    if !removing && store.path().is_none() {
        loaded = store.load();
        if let Some(why) = &loaded.problem {
            eprintln!("{}", lang.fmt("config.invalid", &[("why", why)]));
        }
    }
    let cli = match parsed {
        Ok(cli) => cli,
        // 不用 e.exit()，它會直接結束行程而略過結尾的空行
        Err(e)
            if !e.use_stderr()
                || e.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand =>
        {
            let _ = e.print();
            return ExitCode::from(if e.use_stderr() { EXIT_USAGE } else { 0 });
        }
        Err(e) => {
            eprintln!("{}", parse_error(lang, &e));
            return ExitCode::from(EXIT_USAGE);
        }
    };
    // 安靜模式忽略設定檔的顯示日誌，明確指定 --log 時仍輸出
    let log = (cli.log || (loaded.config.show_log && !cli.quiet)).then_some(lang);
    let result = match cli.command {
        Command::RemoveConfig { confirm } => remove_config(lang, &mut store, confirm),
        command => execute(lang, log, command),
    };
    // 整個作業的成敗也記入日誌，只看導出的日誌即可判斷
    let stopped = match &result {
        Ok(_) => None,
        Err(Failure::Message(m)) => Some(m.clone()),
        Err(Failure::Core(Error::Conflicts(_))) => Some(lang.error(&Error::Conflicts(Vec::new()))),
        Err(Failure::Core(e)) => Some(lang.error(e)),
    };
    let code = match result {
        Ok(code) => ExitCode::from(code),
        Err(Failure::Message(m)) => {
            eprintln!("{m}");
            ExitCode::from(EXIT_ERROR)
        }
        Err(Failure::Core(Error::Conflicts(conflicts))) => {
            for c in &conflicts {
                eprintln!("{}", lang.conflict(c));
            }
            eprintln!("{}", lang.error(&Error::Conflicts(Vec::new())));
            if !conflicts.iter().any(|c| c.is_blocking()) {
                eprintln!("{}", lang.t("cli.allow_conflicts_hint"));
            }
            ExitCode::from(EXIT_CONFLICT)
        }
        Err(Failure::Core(e)) => {
            eprintln!("{}", lang.error(&e));
            ExitCode::from(EXIT_ERROR)
        }
    };
    if log.is_some() {
        let (level, text) = match stopped {
            None => (Level::Info, lang.t("log.finished").to_string()),
            Some(why) => (Level::Error, lang.fmt("log.stopped", &[("why", &why)])),
        };
        eprintln!("{}", logline::format(&logline::now(), level, &text));
    }
    code
}
