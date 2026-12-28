//! 單行比對：收集所有規則的候選命中，再依長詞優先挑選不重疊者

use std::collections::{BTreeMap, HashMap};

use aho_corasick::AhoCorasick;
use regex::{Regex, RegexBuilder};

use crate::rules::{Mode, Rule, check_references};
use crate::{Error, Result, ip};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub start: usize,
    pub end: usize,
    pub rule: usize,
    pub replacement: String,
}

pub struct Matcher {
    rules: Vec<Rule>,
    literals: Option<(AhoCorasick, Vec<usize>)>,
    patterns: Vec<(usize, Regex)>,
    /// 位址與規則索引
    addresses: HashMap<String, usize>,
}

impl Matcher {
    pub fn new(rules: &[Rule]) -> Result<Self> {
        let mut literal_rules = Vec::new();
        let mut patterns = Vec::new();
        let mut addresses = HashMap::new();
        for (i, rule) in rules.iter().enumerate() {
            let fail = |why: &str| Error::Table(i + 2, why.to_string());
            if rule.original.is_empty() {
                return Err(fail("reason.empty_original"));
            }
            if rule.mode != Mode::Regex && rule.original.contains(['\r', '\n']) {
                return Err(fail("reason.multiline_original"));
            }
            match rule.mode {
                Mode::Literal => literal_rules.push(i),
                Mode::Ip => {
                    if rule.original.parse::<std::net::IpAddr>().is_err() {
                        return Err(fail("reason.not_ip"));
                    }
                    addresses.entry(rule.original.clone()).or_insert(i);
                }
                Mode::IgnoreCase => {
                    let re = RegexBuilder::new(&regex::escape(&rule.original))
                        .case_insensitive(true)
                        .build()
                        .map_err(|e| fail(&e.to_string()))?;
                    patterns.push((i, re));
                }
                Mode::Regex => {
                    let re = Regex::new(&rule.original).map_err(|e| fail(&e.to_string()))?;
                    if re.is_match("") {
                        return Err(fail("reason.empty_match"));
                    }
                    check_references(&re, &rule.replacement)
                        .map_err(|r| fail(&format!("reason.unknown_group:{r}")))?;
                    patterns.push((i, re));
                }
            }
        }
        let literals = if literal_rules.is_empty() {
            None
        } else {
            let automaton = AhoCorasick::new(literal_rules.iter().map(|&i| &rules[i].original))
                .map_err(|e| Error::Table(0, e.to_string()))?;
            Some((automaton, literal_rules))
        };
        Ok(Self {
            rules: rules.to_vec(),
            literals,
            patterns,
            addresses,
        })
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// 回傳依起始位置排序、互不重疊的命中
    pub fn find(&self, line: &str) -> Vec<Match> {
        let mut found: Vec<Match> = Vec::new();
        if let Some((automaton, ids)) = &self.literals {
            for m in automaton.find_overlapping_iter(line) {
                let rule = ids[m.pattern().as_usize()];
                found.push(Match {
                    start: m.start(),
                    end: m.end(),
                    rule,
                    replacement: self.rules[rule].replacement.clone(),
                });
            }
        }
        if !self.addresses.is_empty() {
            for (start, end) in ip::find(line) {
                if let Some(&rule) = self.addresses.get(&line[start..end]) {
                    found.push(Match {
                        start,
                        end,
                        rule,
                        replacement: self.rules[rule].replacement.clone(),
                    });
                }
            }
        }
        for (rule, re) in &self.patterns {
            let template = &self.rules[*rule];
            for caps in re.captures_iter(line) {
                let Some(m) = caps.get(0).filter(|m| !m.is_empty()) else {
                    continue;
                };
                let mut replacement = String::new();
                if template.mode == Mode::Regex {
                    caps.expand(&template.replacement, &mut replacement);
                } else {
                    replacement.clone_from(&template.replacement);
                }
                found.push(Match {
                    start: m.start(),
                    end: m.end(),
                    rule: *rule,
                    replacement,
                });
            }
        }
        if found.len() < 2 {
            return found;
        }
        found.sort_by(|a, b| {
            (b.end - b.start)
                .cmp(&(a.end - a.start))
                .then(a.start.cmp(&b.start))
                .then(a.rule.cmp(&b.rule))
        });
        let mut chosen: BTreeMap<usize, Match> = BTreeMap::new();
        for m in found {
            let overlaps = chosen
                .range(..m.end)
                .next_back()
                .is_some_and(|(_, p)| p.end > m.start);
            if !overlaps {
                chosen.insert(m.start, m);
            }
        }
        chosen.into_values().collect()
    }

    /// 將整段字串（例如檔名）套用轉換表
    pub fn replace(&self, s: &str) -> String {
        let mut out = String::new();
        let mut last = 0;
        for m in self.find(s) {
            out.push_str(&s[last..m.start]);
            out.push_str(&m.replacement);
            last = m.end;
        }
        out.push_str(&s[last..]);
        out
    }
}
