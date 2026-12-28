//! 字詞轉換表

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Mode {
    #[default]
    Literal,
    IgnoreCase,
    Regex,
    /// 完整的 IP 位址，不比對較長位址的一部分
    Ip,
}

impl Mode {
    pub const ALL: [Mode; 4] = [Mode::Literal, Mode::IgnoreCase, Mode::Regex, Mode::Ip];

    pub fn key(self) -> &'static str {
        match self {
            Self::Literal => "literal",
            Self::IgnoreCase => "ignore-case",
            Self::Regex => "regex",
            Self::Ip => "ip",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "" => Some(Self::Literal),
            other => Self::ALL
                .into_iter()
                .find(|m| m.key().eq_ignore_ascii_case(other)),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    pub original: String,
    pub replacement: String,
    pub mode: Mode,
}

/// 檢查替換字詞中的擷取群組引用是否都存在
pub(crate) fn check_references(re: &Regex, replacement: &str) -> std::result::Result<(), String> {
    let mut rest = replacement;
    while let Some(at) = rest.find('$') {
        rest = &rest[at + 1..];
        if let Some(after) = rest.strip_prefix('$') {
            rest = after;
            continue;
        }
        let name = match rest.strip_prefix('{') {
            Some(inner) => match inner.split_once('}') {
                Some((name, _)) => name,
                None => return Err("${".to_string()),
            },
            None => {
                let end = rest
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(rest.len());
                &rest[..end]
            }
        };
        if name.is_empty() {
            continue;
        }
        let known = match name.parse::<usize>() {
            Ok(index) => index < re.captures_len(),
            Err(_) => re.capture_names().flatten().any(|n| n == name),
        };
        if !known {
            return Err(format!("${name}"));
        }
    }
    Ok(())
}

/// 讀取 CSV 字詞轉換表（UTF-8 或 Big5），第一列為標題列
pub fn parse_csv(bytes: &[u8]) -> Result<Vec<Rule>> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let text = match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::BIG5
            .decode_without_bom_handling_and_without_replacement(bytes)
            .ok_or_else(|| Error::Table(0, "reason.encoding".into()))?
            .into_owned(),
    };
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .from_reader(text.as_bytes());
    let header = reader
        .headers()
        .map_err(|e| Error::Table(1, e.to_string()))?;
    let names: Vec<String> = header
        .iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    if names.len() < 2 || names[0] != "original" || names[1] != "replacement" {
        return Err(Error::Table(1, "reason.header".into()));
    }
    let mut rules = Vec::new();
    for (i, record) in reader.records().enumerate() {
        let row = i + 2;
        let record = record.map_err(|e| Error::Table(row, e.to_string()))?;
        let original = record.get(0).unwrap_or_default().to_string();
        if original.is_empty() && record.iter().all(str::is_empty) {
            continue;
        }
        let replacement = record
            .get(1)
            .ok_or_else(|| Error::Table(row, "reason.missing_replacement".into()))?
            .to_string();
        let mode = Mode::parse(record.get(2).unwrap_or_default())
            .ok_or_else(|| Error::Table(row, "reason.mode".into()))?;
        rules.push(Rule {
            original,
            replacement,
            mode,
        });
    }
    Ok(rules)
}

/// 匯出為含 BOM 的 UTF-8 CSV
pub fn to_csv(rules: &[Rule]) -> Vec<u8> {
    let mut writer = csv::Writer::from_writer(vec![0xEF, 0xBB, 0xBF]);
    // 寫入記憶體不會失敗
    let _ = writer.write_record(["original", "replacement", "mode"]);
    for r in rules {
        let _ = writer.write_record([r.original.as_str(), r.replacement.as_str(), r.mode.key()]);
    }
    writer.into_inner().unwrap_or_default()
}
