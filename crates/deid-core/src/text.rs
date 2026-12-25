//! 編碼判讀與解碼。只替換命中的位元組區段，因此解碼時需保留位置對應

use std::borrow::Cow;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use encoding_rs::BIG5;
use serde::{Deserialize, Serialize};

const BLOCK: usize = 4 * 1024 * 1024;
const NOT_BOUNDARY: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Big5,
}

impl Encoding {
    pub fn name(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf16Le => "UTF-16LE",
            Self::Utf16Be => "UTF-16BE",
            Self::Big5 => "Big5",
        }
    }

    fn is_utf16(self) -> bool {
        matches!(self, Self::Utf16Le | Self::Utf16Be)
    }

    /// 以此編碼表示字串；無法表示時回傳 `None`
    pub fn encode(self, s: &str) -> Option<Vec<u8>> {
        match self {
            Self::Utf8 => Some(s.as_bytes().to_vec()),
            Self::Utf16Le => Some(s.encode_utf16().flat_map(u16::to_le_bytes).collect()),
            Self::Utf16Be => Some(s.encode_utf16().flat_map(u16::to_be_bytes).collect()),
            Self::Big5 => {
                let (bytes, _, unmappable) = BIG5.encode(s);
                (!unmappable).then(|| bytes.into_owned())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextKind {
    pub encoding: Encoding,
    pub bom_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detection {
    Text(TextKind),
    Binary,
    Unknown,
}

/// 解碼後的區塊，附帶解碼位置與原始位元組位置的對應
pub struct Decoded<'a> {
    pub text: Cow<'a, str>,
    map: Option<Vec<u32>>,
}

impl Decoded<'_> {
    /// 解碼後位置換算回原始位置；落在字元中間時回傳 `None`
    pub fn source_offset(&self, at: usize) -> Option<usize> {
        match &self.map {
            None => Some(at),
            Some(m) => m
                .get(at)
                .copied()
                .filter(|&v| v != NOT_BOUNDARY)
                .map(|v| v as usize),
        }
    }
}

fn push_mapped(text: &mut String, map: &mut Vec<u32>, src: usize, s: &str) {
    map.push(src as u32);
    map.extend(std::iter::repeat_n(NOT_BOUNDARY, s.len().saturating_sub(1)));
    text.push_str(s);
}

pub fn decode(bytes: &[u8], encoding: Encoding) -> Option<Decoded<'_>> {
    if encoding == Encoding::Utf8 {
        let s = std::str::from_utf8(bytes).ok()?;
        return Some(Decoded {
            text: Cow::Borrowed(s),
            map: None,
        });
    }
    let mut text = String::with_capacity(bytes.len() * 3 / 2);
    let mut map: Vec<u32> = Vec::with_capacity(bytes.len() * 3 / 2 + 1);
    let mut i = 0;
    if encoding.is_utf16() {
        if bytes.len() % 2 != 0 {
            return None;
        }
        let unit = |at: usize| {
            let pair = [bytes[at], bytes[at + 1]];
            if encoding == Encoding::Utf16Le {
                u16::from_le_bytes(pair)
            } else {
                u16::from_be_bytes(pair)
            }
        };
        let mut buf = [0u8; 4];
        while i < bytes.len() {
            let first = unit(i);
            let (c, len) = if (0xD800..0xDC00).contains(&first) {
                if i + 4 > bytes.len() {
                    return None;
                }
                let c = char::decode_utf16([first, unit(i + 2)]).next()?.ok()?;
                (c, 4)
            } else {
                (char::from_u32(u32::from(first))?, 2)
            };
            push_mapped(&mut text, &mut map, i, c.encode_utf8(&mut buf));
            i += len;
        }
    } else {
        while i < bytes.len() {
            if bytes[i] < 0x80 {
                map.push(i as u32);
                text.push(bytes[i] as char);
                i += 1;
                continue;
            }
            let seq = bytes.get(i..i + 2)?;
            let s = BIG5.decode_without_bom_handling_and_without_replacement(seq)?;
            push_mapped(&mut text, &mut map, i, &s);
            i += 2;
        }
    }
    map.push(i as u32);
    Some(Decoded {
        text: Cow::Owned(text),
        map: Some(map),
    })
}

/// 以行邊界分塊讀取，控制大型檔案的記憶體用量
pub struct Chunker<R> {
    reader: R,
    encoding: Encoding,
    pending: Vec<u8>,
    eof: bool,
}

impl<R: Read> Chunker<R> {
    pub fn new(reader: R, encoding: Encoding) -> Self {
        Self {
            reader,
            encoding,
            pending: Vec::new(),
            eof: false,
        }
    }

    fn last_newline(&self, from: usize) -> Option<usize> {
        let p = &self.pending;
        match self.encoding {
            Encoding::Utf8 | Encoding::Big5 => p[from..]
                .iter()
                .rposition(|&b| b == b'\n')
                .map(|i| from + i + 1),
            Encoding::Utf16Le | Encoding::Utf16Be => {
                let nl: [u8; 2] = if self.encoding == Encoding::Utf16Le {
                    [b'\n', 0]
                } else {
                    [0, b'\n']
                };
                let start = from & !1;
                (start / 2..p.len() / 2)
                    .rev()
                    .find(|&u| p[u * 2..u * 2 + 2] == nl)
                    .map(|u| u * 2 + 2)
            }
        }
    }

    pub fn next_chunk(&mut self) -> io::Result<Option<Vec<u8>>> {
        let mut scanned = 0;
        loop {
            if let Some(end) = self.last_newline(scanned) {
                let rest = self.pending.split_off(end);
                return Ok(Some(std::mem::replace(&mut self.pending, rest)));
            }
            if self.eof {
                let last = std::mem::take(&mut self.pending);
                return Ok((!last.is_empty()).then_some(last));
            }
            scanned = self.pending.len();
            let read = (&mut self.reader)
                .take(BLOCK as u64)
                .read_to_end(&mut self.pending)?;
            self.eof = read == 0;
        }
    }
}

fn valid_as(path: &Path, kind: TextKind) -> io::Result<Option<bool>> {
    let mut file = File::open(path)?;
    io::copy(&mut (&mut file).take(kind.bom_len as u64), &mut io::sink())?;
    let mut chunks = Chunker::new(file, kind.encoding);
    while let Some(chunk) = chunks.next_chunk()? {
        if !kind.encoding.is_utf16() && chunk.contains(&0) {
            return Ok(None);
        }
        let Some(decoded) = decode(&chunk, kind.encoding) else {
            return Ok(Some(false));
        };
        // 無 BOM 的 UTF-16 只靠位元組分布猜測，含控制字元時視為二進位檔
        if kind.encoding.is_utf16()
            && kind.bom_len == 0
            && decoded
                .text
                .contains(|c: char| c.is_control() && !"\t\r\n\x0c\x1b".contains(c))
        {
            return Ok(None);
        }
    }
    Ok(Some(true))
}

fn guess_utf16(sample: &[u8]) -> Option<Encoding> {
    let units = sample.len() / 2;
    if units == 0 {
        return None;
    }
    let zeros = |offset: usize| (0..units).filter(|u| sample[u * 2 + offset] == 0).count();
    let (first, second) = (zeros(0), zeros(1));
    if second * 10 > units * 3 && first * 20 < units {
        Some(Encoding::Utf16Le)
    } else if first * 10 > units * 3 && second * 20 < units {
        Some(Encoding::Utf16Be)
    } else {
        None
    }
}

/// 判讀檔案是否為可處理的文字檔及其編碼
pub fn detect(path: &Path) -> io::Result<Detection> {
    let mut sample = Vec::new();
    File::open(path)?.take(64 * 1024).read_to_end(&mut sample)?;

    let bom = [
        (&[0xEF, 0xBB, 0xBF][..], Encoding::Utf8),
        (&[0xFF, 0xFE][..], Encoding::Utf16Le),
        (&[0xFE, 0xFF][..], Encoding::Utf16Be),
    ]
    .into_iter()
    .find(|(b, _)| sample.starts_with(b));

    let candidates: Vec<TextKind> = match bom {
        Some((b, encoding)) => vec![TextKind {
            encoding,
            bom_len: b.len(),
        }],
        None if sample.contains(&0) => match guess_utf16(&sample) {
            Some(encoding) => vec![TextKind {
                encoding,
                bom_len: 0,
            }],
            None => return Ok(Detection::Binary),
        },
        None => [Encoding::Utf8, Encoding::Big5]
            .map(|encoding| TextKind {
                encoding,
                bom_len: 0,
            })
            .to_vec(),
    };

    for kind in candidates {
        match valid_as(path, kind)? {
            Some(true) => return Ok(Detection::Text(kind)),
            Some(false) => {}
            None => return Ok(Detection::Binary),
        }
    }
    Ok(Detection::Unknown)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detected(bytes: &[u8]) -> Detection {
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), bytes).unwrap();
        detect(file.path()).unwrap()
    }

    #[test]
    fn small_binary_is_not_utf16() {
        assert_eq!(detected(&[0, 1]), Detection::Binary);
        assert_eq!(detected(&[1, 0, 2, 0]), Detection::Binary);
    }

    #[test]
    fn utf16_without_bom_is_recognised() {
        let bytes: Vec<u8> = "abc 測試\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let kind = TextKind {
            encoding: Encoding::Utf16Le,
            bom_len: 0,
        };
        assert_eq!(detected(&bytes), Detection::Text(kind));
    }
}
