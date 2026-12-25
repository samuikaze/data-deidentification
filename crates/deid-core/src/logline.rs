//! 日誌行的時間戳記與等級

use std::fmt;

use crate::job::Event;
use crate::report::Issue;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Warn,
    Error,
}

impl fmt::Display for Level {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Error => "ERROR",
        })
    }
}

impl From<&Event> for Level {
    fn from(event: &Event) -> Self {
        match event {
            Event::Issue { issue, .. } => match issue {
                Issue::Failed(_) => Level::Error,
                Issue::Unselected => Level::Info,
                _ => Level::Warn,
            },
            _ => Level::Info,
        }
    }
}

/// 本機目前時間
pub fn now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

/// 組成一行日誌
pub fn format(time: &str, level: Level, text: &str) -> String {
    format!("{time} [{level}] {text}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn level_follows_the_issue() {
        let issue = |issue| Event::Issue {
            path: "a".into(),
            issue,
        };
        assert_eq!(Level::from(&issue(Issue::Binary)), Level::Warn);
        assert_eq!(Level::from(&issue(Issue::Failed("x".into()))), Level::Error);
        assert_eq!(
            format("2026-01-02 03:04:05", Level::Info, "done"),
            "2026-01-02 03:04:05 [INFO] done"
        );
    }
}
