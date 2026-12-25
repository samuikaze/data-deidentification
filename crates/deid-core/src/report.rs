/// 作業報告中的項目類型
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Issue {
    Binary,
    UnknownEncoding,
    Unselected,
    Symlink,
    NonUnicodeName,
    Failed(String),
    /// 檔案在試跑之後有變動，或不在命中清單中
    ChangedSincePreview,
    /// 還原時無法定位的替換處數量
    NeedsManual(usize),
    Missing,
    /// 驗證未通過或部分還原，保留備份
    BackupKept(String),
}

#[derive(Debug, Clone)]
pub struct Item {
    pub path: String,
    pub issue: Issue,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub items: Vec<Item>,
}

impl Report {
    pub fn push(&mut self, path: impl Into<String>, issue: Issue) {
        self.items.push(Item {
            path: path.into(),
            issue,
        });
    }

    /// 是否有需要使用者注意的失敗（未處理檔案不算失敗）
    pub fn has_failures(&self) -> bool {
        self.items.iter().any(|i| {
            matches!(
                i.issue,
                Issue::Failed(_)
                    | Issue::ChangedSincePreview
                    | Issue::NeedsManual(_)
                    | Issue::Missing
                    | Issue::BackupKept(_)
            )
        })
    }
}
