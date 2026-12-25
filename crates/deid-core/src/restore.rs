//! 依逆向轉換檔還原

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use aho_corasick::AhoCorasick;

use crate::engine::hash_file;
use crate::error::IoContext;
use crate::job::{
    Event, Output, Progress, ScanOptions, Stage, Summary, backup, backup_dir, check_output, commit,
    forbid_inside, join_rel, list_files, remove_backup, temp_beside,
};
use crate::mapfile::{self, FileRecord, HitRecord, Rename};
use crate::report::Issue;
use crate::{Error, Result};

#[derive(Debug, Clone)]
pub struct RestoreOptions {
    pub target: PathBuf,
    pub map: PathBuf,
    pub password: Option<String>,
    pub output: Output,
    pub keep_backup: bool,
}

fn mismatch() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "reason.map_mismatch")
}

/// 檔案未被修改時，依紀錄的位置串流還原
pub(crate) fn apply_by_offset(
    path: &Path,
    hits: &[HitRecord],
    out: &mut dyn Write,
) -> io::Result<()> {
    let mut file = io::BufReader::new(File::open(path)?);
    let mut at = 0u64;
    for hit in hits {
        let gap = hit.out_offset.checked_sub(at).ok_or_else(mismatch)?;
        if io::copy(&mut (&mut file).take(gap), out)? != gap {
            return Err(mismatch());
        }
        let mut found = vec![0; hit.replaced.len()];
        file.read_exact(&mut found)?;
        if found != hit.replaced {
            return Err(mismatch());
        }
        out.write_all(&hit.original)?;
        at = hit.out_offset + hit.replaced.len() as u64;
    }
    io::copy(&mut file, out)?;
    Ok(())
}

/// 尋找唯一出現位置
fn unique(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    let automaton = AhoCorasick::new([needle]).ok()?;
    let mut found = automaton.find_overlapping_iter(haystack);
    let first = found.next()?.start();
    found.next().is_none().then_some(first)
}

/// 檔案被修改過時，以替換內容加前後文定位；回傳結果與無法定位的數量
fn apply_by_context(content: &[u8], hits: &[HitRecord]) -> (Vec<u8>, usize) {
    let mut found: Vec<(usize, &HitRecord)> = Vec::new();
    for hit in hits {
        let candidates = [
            (&hit.before[..], &hit.after[..]),
            (&hit.before[..], &[][..]),
            (&[][..], &hit.after[..]),
        ];
        let position = candidates.into_iter().find_map(|(before, after)| {
            if before.is_empty() && after.is_empty() {
                return None;
            }
            let needle = [before, &hit.replaced, after].concat();
            unique(content, &needle).map(|p| p + before.len())
        });
        if let Some(p) = position {
            found.push((p, hit));
        }
    }
    found.sort_by_key(|(p, _)| *p);
    let mut out = Vec::with_capacity(content.len());
    let mut at = 0;
    let mut applied = 0;
    for (position, hit) in found {
        if position < at {
            continue;
        }
        out.extend_from_slice(&content[at..position]);
        out.extend_from_slice(&hit.original);
        at = position + hit.replaced.len();
        applied += 1;
    }
    out.extend_from_slice(&content[at..]);
    (out, hits.len() - applied)
}

/// 拒絕逆向轉換檔中會跳出目標資料夾的路徑
fn safe(rel: &str) -> bool {
    !rel.is_empty()
        && rel
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != ".." && !p.contains(['\\', ':']))
}

/// 將轉換後的相對路徑換回原始路徑
fn original_rel(current: &str, renames: &[Rename]) -> String {
    let mut rel = current.to_string();
    for r in renames.iter().rev() {
        let renamed = match r.path.rsplit_once('/') {
            Some((parent, _)) => format!("{parent}/{}", r.new_name),
            None => r.new_name.clone(),
        };
        if rel == renamed {
            rel = r.path.clone();
        } else if let Some(rest) = rel.strip_prefix(&format!("{renamed}/")) {
            rel = format!("{}/{rest}", r.path);
        }
    }
    rel
}

struct Restored {
    temp: tempfile::NamedTempFile,
    unresolved: usize,
    exact: bool,
}

fn rebuild(current: &Path, target: &Path, record: &FileRecord) -> io::Result<Restored> {
    let hash = hash_file(current)?;
    let temp = temp_beside(target)?;
    let mut out = BufWriter::new(temp.as_file());
    let mut unresolved = 0;
    let exact = if hash == record.output_hash {
        apply_by_offset(current, &record.hits, &mut out)?;
        true
    } else if hash == record.source_hash {
        io::copy(&mut File::open(current)?, &mut out)?;
        true
    } else {
        let (bytes, missing) = apply_by_context(&fs::read(current)?, &record.hits);
        unresolved = missing;
        out.write_all(&bytes)?;
        false
    };
    out.flush()?;
    drop(out);
    if exact && hash_file(temp.path())? != record.source_hash {
        return Err(mismatch());
    }
    Ok(Restored {
        temp,
        unresolved,
        exact,
    })
}

pub fn restore(options: &RestoreOptions, progress: &Progress) -> Result<Summary> {
    let contents = mapfile::read(&options.map, options.password.as_deref())?;
    let target = &options.target;
    fs::metadata(target).at(target)?;
    let single_file = contents.job.single_file;
    if single_file != target.is_file() {
        return Err(Error::BadMap);
    }
    let paths_ok = contents
        .files
        .iter()
        .all(|f| safe(&f.path) && safe(&f.new_path))
        && contents
            .renames
            .iter()
            .all(|r| safe(&r.path) && safe(&r.new_name) && !r.new_name.contains('/'));
    if !paths_ok {
        return Err(Error::BadMap);
    }
    let in_place = matches!(options.output, Output::InPlace);
    match &options.output {
        Output::To(out) => check_output(target, out, single_file)?,
        Output::InPlace if !single_file => forbid_inside(&options.map, target)?,
        Output::InPlace => {}
    }

    let mut summary = Summary::default();
    let backups = backup_dir(&options.map).join("restore");
    if in_place && backups.exists() {
        return Err(Error::Exists(backups));
    }
    let mut handled = std::collections::HashSet::new();
    let total = contents.files.len();
    let mut sent = 0;
    progress.emit(Event::Stage(Stage::Restore));
    for (i, record) in contents.files.iter().enumerate() {
        progress.issues(&summary.report, &mut sent);
        progress.step(i, total, &record.path)?;
        let current = if single_file {
            target.clone()
        } else {
            let renamed = join_rel(target, &record.new_path);
            if renamed.is_file() {
                handled.insert(record.new_path.clone());
                renamed
            } else {
                handled.insert(record.path.clone());
                join_rel(target, &record.path)
            }
        };
        if !current.is_file() {
            summary.report.push(&record.path, Issue::Missing);
            continue;
        }
        let destination = match &options.output {
            Output::To(out) if single_file => out.clone(),
            Output::To(out) => join_rel(out, &record.path),
            Output::InPlace => current.clone(),
        };
        let done = (|| -> io::Result<()> {
            let restored = rebuild(&current, &destination, record)?;
            let saved = if in_place {
                Some(backup(&current, &backups, &record.path)?)
            } else {
                None
            };
            commit(restored.temp, &destination, &current)?;
            if restored.unresolved > 0 {
                summary
                    .report
                    .push(&record.path, Issue::NeedsManual(restored.unresolved));
            }
            if let Some(saved) = saved {
                let verified = restored.exact
                    && hash_file(&destination).is_ok_and(|h| h == record.source_hash);
                if restored.unresolved > 0 || (restored.exact && !verified) {
                    let kept = saved.display().to_string();
                    summary.report.push(&record.path, Issue::BackupKept(kept));
                } else if !options.keep_backup {
                    remove_backup(&saved, &backups)?;
                }
            }
            summary.files += 1;
            summary.hits += record.hits.len() - restored.unresolved;
            progress.emit(Event::Restored {
                path: record.path.clone(),
                hits: record.hits.len() - restored.unresolved,
            });
            Ok(())
        })();
        if let Err(e) = done {
            summary
                .report
                .push(&record.path, Issue::Failed(e.to_string()));
        }
    }
    // 清掉空的備份根目錄
    let _ = fs::remove_dir(&backups);
    let _ = fs::remove_dir(backup_dir(&options.map));

    if single_file {
        if in_place
            && let (Some(rename), Some(parent)) = (contents.renames.first(), target.parent())
            && target
                .file_name()
                .is_some_and(|n| n == rename.new_name.as_str())
        {
            let to = parent.join(&rename.path);
            if to.exists() {
                summary
                    .report
                    .push(&rename.path, Issue::Failed("reason.already_exists".into()));
            } else {
                fs::rename(target, &to).at(target)?;
            }
        }
        progress.issues(&summary.report, &mut sent);
        return Ok(summary);
    }

    progress.issues(&summary.report, &mut sent);
    match &options.output {
        Output::To(out) => {
            // 其他未經轉換的檔案一併帶到輸出資料夾，檔名換回原始名稱
            let mut scan = ScanOptions::new(target);
            scan.excluded_dirs.clear();
            let (files, _) = list_files(&scan)?;
            for entry in files {
                progress.step(total, total, &entry.rel)?;
                if handled.contains(&entry.rel) {
                    continue;
                }
                let to = join_rel(out, &original_rel(&entry.rel, &contents.renames));
                if to.exists() {
                    continue;
                }
                let copied = to
                    .parent()
                    .map_or(Ok(()), fs::create_dir_all)
                    .and_then(|()| fs::copy(&entry.path, &to));
                match copied {
                    Ok(_) => progress.emit(Event::Copied {
                        path: entry.rel.clone(),
                    }),
                    Err(e) => summary
                        .report
                        .push(&entry.rel, Issue::Failed(e.to_string())),
                }
            }
        }
        Output::InPlace => {
            for r in contents.renames.iter().rev() {
                let to = join_rel(target, &r.path);
                let from = to.with_file_name(&r.new_name);
                if !from.exists() {
                    continue;
                }
                let case_only = r.new_name.to_lowercase()
                    == to
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase();
                if to.exists() && !case_only {
                    summary
                        .report
                        .push(&r.path, Issue::Failed("reason.already_exists".into()));
                } else if let Err(e) = fs::rename(&from, &to) {
                    summary.report.push(&r.path, Issue::Failed(e.to_string()));
                }
            }
        }
    }
    progress.issues(&summary.report, &mut sent);
    Ok(summary)
}
