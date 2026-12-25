//! 命中清單：試跑產出，使用者修改「apply」欄後依清單執行

use std::collections::HashMap;

use crate::job::{Exclusions, Preview};
use crate::{Error, Result};

const HEADER: [&str; 8] = [
    "file",
    "line",
    "column",
    "original",
    "replacement",
    "context",
    "hash",
    "apply",
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    let mut out = [0u8; 32];
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

pub fn to_csv(preview: &Preview) -> Vec<u8> {
    let mut writer = csv::Writer::from_writer(vec![0xEF, 0xBB, 0xBF]);
    // 寫入記憶體不會失敗
    let _ = writer.write_record(HEADER);
    for file in &preview.files {
        let hash = hex(&file.source_hash);
        for h in &file.hits {
            let context = format!("{}[{}]{}", h.context_before, h.original, h.context_after);
            let _ = writer.write_record([
                &file.rel,
                &h.line.to_string(),
                &h.column.to_string(),
                &h.original,
                &h.replacement,
                &context,
                &hash,
                "Y",
            ]);
        }
    }
    writer.into_inner().unwrap_or_default()
}

pub struct Plan {
    pub excluded: Exclusions,
    pub expected: HashMap<String, [u8; 32]>,
}

pub fn parse(bytes: &[u8]) -> Result<Plan> {
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let mut reader = csv::Reader::from_reader(bytes);
    let header = reader.headers().map_err(|_| Error::Plan(1))?;
    if header.iter().ne(HEADER) {
        return Err(Error::Plan(1));
    }
    let mut plan = Plan {
        excluded: Exclusions::new(),
        expected: HashMap::new(),
    };
    for (i, record) in reader.records().enumerate() {
        let bad = || Error::Plan(i + 2);
        let record = record.map_err(|_| bad())?;
        let field = |n| record.get(n).ok_or_else(bad);
        let file = field(0)?.to_string();
        let line = field(1)?.trim().parse().map_err(|_| bad())?;
        let column = field(2)?.trim().parse().map_err(|_| bad())?;
        plan.expected
            .insert(file.clone(), unhex(field(6)?).ok_or_else(bad)?);
        match field(7)?.trim().to_ascii_lowercase().as_str() {
            "y" | "yes" | "是" | "1" => {}
            "n" | "no" | "否" | "0" => {
                plan.excluded.insert((file, line, column));
            }
            _ => return Err(bad()),
        }
    }
    Ok(plan)
}
