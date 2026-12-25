//! 單一檔案的串流轉換

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::matcher::Matcher;
use crate::text::{Chunker, TextKind, decode};

/// 還原時定位用的前後文位元組數
const ANCHOR: usize = 48;
/// 預覽顯示的前後文字元數
const PREVIEW: usize = 20;

#[derive(Debug, Clone)]
pub struct Hit {
    /// 行號與欄號皆從 1 起算
    pub line: u64,
    pub column: u64,
    pub out_offset: u64,
    pub original: String,
    pub replacement: String,
    pub context_before: String,
    pub context_after: String,
    pub original_bytes: Vec<u8>,
    pub replaced_bytes: Vec<u8>,
    pub anchor_before: Vec<u8>,
    pub anchor_after: Vec<u8>,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub hits: Vec<Hit>,
    pub source_hash: [u8; 32],
    pub output_hash: [u8; 32],
    /// 有替換字詞無法以檔案編碼表示
    pub unencodable: Vec<String>,
}

pub fn hash_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0; 1 << 16];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            return Ok(hasher.finalize().into());
        }
        hasher.update(&buf[..n]);
    }
}

fn changed_during_read() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "reason.changed_during_processing",
    )
}

/// 逐行比對並寫出結果
///
/// `skip(line, column)` 回傳 true 時保留原文；`on_text` 收到未被替換的原文片段，
/// 供衝突檢查使用
pub fn process(
    path: &Path,
    kind: TextKind,
    matcher: &Matcher,
    out: &mut dyn Write,
    skip: &dyn Fn(u64, u64) -> bool,
    on_text: &mut dyn FnMut(&str),
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Outcome> {
    let mut file = File::open(path)?;
    let mut bom = vec![0; kind.bom_len];
    file.read_exact(&mut bom)?;
    let mut source = Sha256::new();
    let mut output = Sha256::new();
    source.update(&bom);
    output.update(&bom);
    out.write_all(&bom)?;

    let mut outcome = Outcome::default();
    let mut written = bom.len() as u64;
    let mut line_no = 0u64;
    let mut chunks = Chunker::new(file, kind.encoding);

    while let Some(chunk) = chunks.next_chunk()? {
        if cancelled() {
            return Err(io::Error::from(io::ErrorKind::Interrupted));
        }
        source.update(&chunk);
        let decoded = decode(&chunk, kind.encoding).ok_or_else(changed_during_read)?;
        let text: &str = &decoded.text;
        let mut result = Vec::with_capacity(chunk.len());
        let mut copied = 0; // 已寫入 result 的原始位元組位置
        let first_hit = outcome.hits.len();
        let mut local = Vec::new(); // (在 result 中的位置, 長度)
        let mut line_start = 0;

        for segment in text.split_inclusive('\n') {
            line_no += 1;
            let line = segment.trim_end_matches(['\r', '\n']);
            let mut seen = 0;
            for m in matcher.find(line) {
                let column = line[..m.start].chars().count() as u64 + 1;
                let (Some(from), Some(to)) = (
                    decoded.source_offset(line_start + m.start),
                    decoded.source_offset(line_start + m.end),
                ) else {
                    continue;
                };
                if skip(line_no, column) {
                    continue;
                }
                let Some(replaced) = kind.encoding.encode(&m.replacement) else {
                    outcome.unencodable.push(m.replacement);
                    continue;
                };
                on_text(&line[seen..m.start]);
                seen = m.end;
                result.extend_from_slice(&chunk[copied..from]);
                local.push((result.len(), replaced.len()));
                let before_start = line[..m.start]
                    .char_indices()
                    .rev()
                    .nth(PREVIEW - 1)
                    .map_or(0, |(i, _)| i);
                let after_end = line[m.end..]
                    .char_indices()
                    .nth(PREVIEW)
                    .map_or(line.len(), |(i, _)| m.end + i);
                outcome.hits.push(Hit {
                    line: line_no,
                    column,
                    out_offset: written + result.len() as u64,
                    original: line[m.start..m.end].to_string(),
                    replacement: m.replacement,
                    context_before: line[before_start..m.start].to_string(),
                    context_after: line[m.end..after_end].to_string(),
                    original_bytes: chunk[from..to].to_vec(),
                    replaced_bytes: replaced.clone(),
                    anchor_before: Vec::new(),
                    anchor_after: Vec::new(),
                });
                result.extend_from_slice(&replaced);
                copied = to;
            }
            on_text(&line[seen..]);
            line_start += segment.len();
        }
        result.extend_from_slice(&chunk[copied..]);

        for (hit, &(at, len)) in outcome.hits[first_hit..].iter_mut().zip(&local) {
            hit.anchor_before = result[at.saturating_sub(ANCHOR)..at].to_vec();
            hit.anchor_after = result[at + len..(at + len + ANCHOR).min(result.len())].to_vec();
        }
        output.update(&result);
        out.write_all(&result)?;
        written += result.len() as u64;
    }

    outcome.source_hash = source.finalize().into();
    outcome.output_hash = output.finalize().into();
    Ok(outcome)
}
