//! IP 位址偵測
//!
//! 掃描與「ip」比對方式共用 [`find`]，列出的位址與實際替換的位置因此一致

use std::collections::{BTreeMap, HashSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use crate::engine;
use crate::job::{Progress, Scan};
use crate::matcher::Matcher;
use crate::report::{Issue, Report};
use crate::rules::{Mode, Rule};
use crate::{Error, Result};

/// 找出一行中的 IPv4 與 IPv6 位址，回傳位元組範圍
pub fn find(line: &str) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let part_of_address = |b: u8| b.is_ascii_hexdigit() || b == b':' || b == b'.';
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if !part_of_address(bytes[at]) {
            at += 1;
            continue;
        }
        let start = at;
        while at < bytes.len() && part_of_address(bytes[at]) {
            at += 1;
        }
        find_in_run(line, start, at, &mut found);
    }
    found
}

/// 前後緊鄰英數字代表只是較長字詞的一部分，例如版本號或程式路徑
fn isolated(line: &str, start: usize, end: usize) -> bool {
    let bytes = line.as_bytes();
    let word = |i: usize| bytes.get(i).is_some_and(u8::is_ascii_alphanumeric);
    !(start > 0 && word(start - 1)) && !word(end)
}

fn find_in_run(line: &str, start: usize, end: usize, found: &mut Vec<(usize, usize)>) {
    if let Some(span) = ipv6(line, start, end) {
        found.push(span);
        return;
    }
    // 「IPv6:2001:db8::1」這類前綴會黏在位址前面
    if start > 0
        && line.as_bytes()[start - 1].is_ascii_alphanumeric()
        && let Some(colon) = line[start..end].find(':')
        && let Some(span) = ipv6(line, start + colon + 1, end)
    {
        found.push(span);
        return;
    }
    // 其餘以冒號切開找 IPv4，涵蓋「位址:連接埠」
    let mut from = start;
    for part in line[start..end].split(':') {
        let left = part.len() - part.trim_start_matches('.').len();
        let address = part.trim_matches('.');
        let begin = from + left;
        let stop = begin + address.len();
        if address.parse::<Ipv4Addr>().is_ok() && isolated(line, begin, stop) {
            found.push((begin, stop));
        }
        from += part.len() + 1;
    }
}

fn ipv6(line: &str, mut start: usize, mut end: usize) -> Option<(usize, usize)> {
    let trimmed = |start: usize, end: usize| &line[start..end];
    while trimmed(start, end).starts_with('.') {
        start += 1;
    }
    while trimmed(start, end).ends_with('.') {
        end -= 1;
    }
    // 去掉標點用途的單一冒號，保留「::」
    if trimmed(start, end).starts_with(':') && !trimmed(start, end).starts_with("::") {
        start += 1;
    }
    if trimmed(start, end).ends_with(':') && !trimmed(start, end).ends_with("::") {
        end -= 1;
    }
    let text = trimmed(start, end);
    let valid = text.bytes().any(|b| b.is_ascii_hexdigit())
        && text.parse::<Ipv6Addr>().is_ok()
        && isolated(line, start, end);
    valid.then_some((start, end))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub address: String,
    /// 出現次數，含檔案與資料夾名稱
    pub hits: usize,
    pub files: usize,
}

impl Found {
    /// 本機、未指定位址與子網路遮罩通常不具識別性
    pub fn is_special(&self) -> bool {
        match self.address.parse() {
            Ok(IpAddr::V4(v4)) => v4.is_loopback() || v4.is_unspecified() || v4.octets()[0] == 255,
            Ok(IpAddr::V6(v6)) => v6.is_loopback() || v6.is_unspecified(),
            Err(_) => false,
        }
    }
}

/// 列出掃描結果中出現的所有位址，依位址排序
pub fn scan(scan: &Scan, progress: &Progress) -> Result<(Vec<Found>, Report)> {
    let matcher = Matcher::new(&[])?;
    let mut totals: BTreeMap<(IpAddr, String), (usize, usize)> = BTreeMap::new();
    let mut report = Report::default();
    let total = scan.text.len();
    for (i, (entry, kind)) in scan.text.iter().enumerate() {
        progress.step(i, total, &entry.rel)?;
        let mut here: BTreeMap<String, usize> = BTreeMap::new();
        let mut collect = |text: &str| {
            for (start, end) in find(text) {
                *here.entry(text[start..end].to_string()).or_default() += 1;
            }
        };
        entry.rel.split('/').for_each(&mut collect);
        let result = engine::process(
            &entry.path,
            *kind,
            &matcher,
            &mut io::sink(),
            &|_, _| false,
            &mut collect,
            &|| progress.cancelled(),
        );
        match result {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(Error::Cancelled),
            Err(e) => report.push(&entry.rel, Issue::Failed(e.to_string())),
        }
        for (address, hits) in here {
            if let Ok(parsed) = address.parse() {
                let sum = totals.entry((parsed, address)).or_default();
                sum.0 += hits;
                sum.1 += 1;
            }
        }
    }
    for (entry, issue) in &scan.other {
        report.push(&entry.rel, issue.clone());
    }
    let found = totals
        .into_iter()
        .map(|((_, address), (hits, files))| Found {
            address,
            hits,
            files,
        })
        .collect();
    Ok((found, report))
}

/// 為每個位址配一個不重複的替換值，取自保留給文件範例的網段
pub fn suggest(found: &[Found]) -> Vec<String> {
    let used: HashSet<&str> = found.iter().map(|f| f.address.as_str()).collect();
    // 候選值是既有位址的開頭時，會被誤判為原文已存在
    let free = |candidate: &String| !used.iter().any(|u| u.starts_with(candidate.as_str()));
    let mut v4 = ["192.0.2", "198.51.100", "203.0.113"]
        .into_iter()
        .flat_map(|net| (1..255).map(move |host| format!("{net}.{host}")))
        // 文件網段用完後改用保留網段
        .chain((1..u32::from(u16::MAX)).map(|n| format!("240.0.{}.{}", n >> 8, n & 255)))
        .filter(free);
    let mut v6 = (1u32..).map(|n| format!("2001:db8::{n:x}")).filter(free);
    found
        .iter()
        .map(|f| {
            let next = if f.address.contains(':') {
                v6.next()
            } else {
                v4.next()
            };
            next.unwrap_or_default()
        })
        .collect()
}

pub fn rule(address: &str, replacement: &str) -> Rule {
    Rule {
        original: address.to_string(),
        replacement: replacement.to_string(),
        mode: Mode::Ip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addresses(line: &str) -> Vec<&str> {
        find(line).into_iter().map(|(s, e)| &line[s..e]).collect()
    }

    #[test]
    fn finds_addresses_in_common_contexts() {
        for (line, expected) in [
            ("host=10.0.0.1:8080", "10.0.0.1"),
            ("位於 192.168.1.20。", "192.168.1.20"),
            ("end with 172.16.0.5.", "172.16.0.5"),
            ("cidr 10.1.0.0/16", "10.1.0.0"),
            ("IP:8.8.8.8", "8.8.8.8"),
            (
                "[2001:db8:85a3::8a2e:370:7334]:443",
                "2001:db8:85a3::8a2e:370:7334",
            ),
            ("IPv6:fe80::1%eth0", "fe80::1"),
            ("addr ::1: refused", "::1"),
            ("::ffff:10.0.0.9", "::ffff:10.0.0.9"),
        ] {
            assert_eq!(addresses(line), [expected], "{line}");
        }
    }

    #[test]
    fn ignores_look_alikes() {
        for line in [
            "v1.2.3.4",
            "1.2.3.4.5",
            "999.1.1.1",
            "12:34:56",
            "00:1a:2b:3c:4d:5e",
            "std::collections",
            "Self::Bad",
            "a :: b",
        ] {
            assert!(addresses(line).is_empty(), "{line}");
        }
    }

    #[test]
    fn suggestions_are_unique_and_avoid_existing_addresses() {
        let found = |address: &str| Found {
            address: address.into(),
            hits: 1,
            files: 1,
        };
        let all = [found("192.0.2.15"), found("10.0.0.1"), found("fe80::1")];
        assert_eq!(suggest(&all), ["192.0.2.2", "192.0.2.3", "2001:db8::1"]);
    }
}
