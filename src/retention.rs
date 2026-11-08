//! Retention rules: purge old backup sets, differentials and incrementals.

use crate::catalog::{group_sets, scan_dir, BackupFile};
use crate::definition::{Retention, RetentionScope, Rule, RuleBy};
use crate::jobs::Progress;
use crate::model::BackupKind;
use crate::util;
use std::collections::HashSet;
use std::path::Path;

fn expired(rule: &Rule, rank: usize, created: i64, now: i64) -> bool {
    if !rule.enabled {
        return false;
    }
    match rule.by {
        RuleBy::Count => rank >= rule.value.max(1) as usize,
        RuleBy::Days => now - created > rule.value as i64 * 86_400,
    }
}

fn delete(f: &BackupFile, progress: &Progress) {
    match std::fs::remove_file(&f.path) {
        Ok(()) => progress.info(format!("Retention: deleted {}", f.path.display())),
        Err(e) => progress.warn(format!("Retention: could not delete {}: {}", f.path.display(), e)),
    }
}

/// Apply the rules to `dir`. `current` is the backup that was just made (or is about to be made);
/// it and its ancestors are never removed.
pub fn apply(dir: &Path, ret: &Retention, is_image: bool, signature: Option<&str>, current: Option<&BackupFile>, progress: &Progress) {
    let now = util::now_unix();
    let all: Vec<BackupFile> = scan_dir(dir)
        .into_iter()
        .filter(|f| f.is_image == is_image)
        .filter(|f| match (ret.scope, signature) {
            (RetentionScope::MatchingSets, Some(sig)) => f.signature == sig,
            _ => true,
        })
        .collect();
    if all.is_empty() {
        return;
    }

    // Everything the current backup depends on is protected.
    let mut protected: HashSet<String> = HashSet::new();
    if let Some(c) = current {
        protected.insert(c.image_id.clone());
        let mut pid = c.parent_id.clone();
        while let Some(id) = pid {
            protected.insert(id.clone());
            pid = all.iter().find(|f| f.image_id == id).and_then(|f| f.parent_id.clone());
        }
        for f in all.iter().filter(|f| f.set_id == c.set_id) {
            // Keep the whole set of the current backup.
            protected.insert(f.image_id.clone());
        }
    }

    let mut deleted: HashSet<String> = HashSet::new();

    // Full: whole sets, ranked by the creation time of the newest member.
    let mut sets = group_sets(&all);
    sets.sort_by(|a, b| b.files[0].created.cmp(&a.files[0].created));
    for (rank, s) in sets.iter().enumerate() {
        let base = &s.files[0];
        if s.files.iter().any(|f| protected.contains(&f.image_id)) {
            continue;
        }
        if expired(&ret.full, rank, base.created, now) {
            for f in &s.files {
                delete(f, progress);
                deleted.insert(f.image_id.clone());
            }
        }
    }

    let remaining: Vec<&BackupFile> = all.iter().filter(|f| !deleted.contains(&f.image_id)).collect();

    // Differential: expire the diff and every incremental that depends on it.
    let mut diffs: Vec<&&BackupFile> = remaining.iter().filter(|f| f.kind == BackupKind::Differential).collect();
    diffs.sort_by(|a, b| b.created.cmp(&a.created));
    for (rank, d) in diffs.iter().enumerate() {
        if protected.contains(&d.image_id) {
            continue;
        }
        if expired(&ret.diff, rank, d.created, now) {
            let mut doomed: HashSet<String> = HashSet::new();
            doomed.insert(d.image_id.clone());
            loop {
                let before = doomed.len();
                for f in &remaining {
                    if let Some(p) = &f.parent_id {
                        if doomed.contains(p) {
                            doomed.insert(f.image_id.clone());
                        }
                    }
                }
                if doomed.len() == before {
                    break;
                }
            }
            if remaining.iter().any(|f| doomed.contains(&f.image_id) && protected.contains(&f.image_id)) {
                continue;
            }
            for f in remaining.iter().filter(|f| doomed.contains(&f.image_id)) {
                if deleted.insert(f.image_id.clone()) {
                    delete(f, progress);
                }
            }
        }
    }

    // Incremental: an incremental can only go when nothing newer depends on it.
    let mut incs: Vec<&&BackupFile> = remaining
        .iter()
        .filter(|f| f.kind == BackupKind::Incremental && !deleted.contains(&f.image_id))
        .collect();
    incs.sort_by(|a, b| b.created.cmp(&a.created));
    for (rank, f) in incs.iter().enumerate() {
        if protected.contains(&f.image_id) {
            continue;
        }
        let has_child = remaining
            .iter()
            .any(|c| c.parent_id.as_deref() == Some(f.image_id.as_str()) && !deleted.contains(&c.image_id));
        if !has_child && expired(&ret.inc, rank, f.created, now) {
            delete(f, progress);
            deleted.insert(f.image_id.clone());
        }
    }

    // Free-space guard: remove the oldest whole sets until enough space is available.
    if let Some(gb) = ret.min_free_gb {
        let need = gb as u64 * (1u64 << 30);
        let mut sets = group_sets(&all.iter().filter(|f| !deleted.contains(&f.image_id)).cloned().collect::<Vec<_>>());
        sets.sort_by_key(|s| s.newest());
        for s in sets {
            match crate::disk::free_space(dir) {
                Some(free) if free < need => {}
                _ => break,
            }
            if s.files.iter().any(|f| protected.contains(&f.image_id)) {
                continue;
            }
            progress.info("Retention: free space below threshold, removing oldest backup set");
            for f in &s.files {
                delete(f, progress);
            }
        }
    }
}
