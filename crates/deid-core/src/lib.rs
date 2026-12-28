//! 資料去識別化核心函式庫：掃描、比對、轉換、逆向轉換檔與還原

pub mod bundle;
pub mod config;
pub mod engine;
pub mod error;
pub mod i18n;
pub mod ip;
pub mod job;
pub mod logline;
pub mod mapfile;
pub mod matcher;
pub mod plan;
pub mod report;
pub mod restore;
pub mod rules;
pub mod text;

pub use error::{Error, Result};
