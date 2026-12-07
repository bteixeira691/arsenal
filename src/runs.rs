//! Local records for model test runs.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::asset::{Asset, Kind};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunRecord {
    /// Unix milliseconds.
    pub at: u64,
    pub kind: Kind,
    pub name: String,
    pub asset_path: String,
    pub model: String,
    pub prompt_hash: String,
    pub prompt_bytes: usize,
    pub args: BTreeMap<String, String>,
    pub user_message: String,
    pub response: String,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub latency_ms: u64,
    pub ttft_ms: Option<u64>,
    pub status: String,
    pub error: Option<String>,
}

fn key(asset: &Asset) -> String {
    let path = fs::canonicalize(&asset.path).unwrap_or_else(|_| asset.path.clone());
    let mut hasher = Sha256::new();
    hasher.update(path.to_string_lossy().as_bytes());
    format!("{:x}", hasher.finalize())
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// Append a run record. Returns the JSON file path.
pub fn record(root: &Path, asset: &Asset, mut run: RunRecord) -> Result<PathBuf> {
    let directory = root.join(key(asset));
    fs::create_dir_all(&directory).with_context(|| format!("creating {}", directory.display()))?;
    if run.at == 0 {
        run.at = now_ms();
    }
    let text = serde_json::to_string_pretty(&run)?;
    let mut suffix = 1;
    loop {
        let path = if suffix == 1 {
            directory.join(format!("{}.json", run.at))
        } else {
            directory.join(format!("{}-{suffix}.json", run.at))
        };
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut file) => {
                use std::io::Write;
                if let Err(error) = file
                    .write_all(text.as_bytes())
                    .and_then(|()| file.sync_all())
                {
                    let _ = fs::remove_file(&path);
                    return Err(error).with_context(|| format!("writing {}", path.display()));
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                suffix += 1;
                if suffix > 10_000 {
                    bail!("no free run record name in {}", directory.display());
                }
            }
            Err(error) => {
                return Err(error).with_context(|| format!("creating {}", path.display()));
            }
        }
    }
}

/// Run records for an asset, newest first.
pub fn list(root: &Path, asset: &Asset) -> Result<Vec<RunRecord>> {
    let directory = root.join(key(asset));
    let entries = match fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(error).with_context(|| format!("reading {}", directory.display()));
        }
    };
    let mut runs = Vec::new();
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        if entry
            .path()
            .extension()
            .is_none_or(|extension| extension != "json")
        {
            continue;
        }
        let text = fs::read_to_string(entry.path())?;
        match serde_json::from_str::<RunRecord>(&text) {
            Ok(run) => runs.push(run),
            Err(error) => eprintln!(
                "warning: ignoring malformed run record {}: {error}",
                entry.path().display()
            ),
        }
    }
    runs.sort_by_key(|run| std::cmp::Reverse(run.at));
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn asset() -> Asset {
        Asset {
            path: PathBuf::from("/tmp/demo/SKILL.md"),
            kind: Kind::Skill,
            source: "/tmp".into(),
            name: "demo".into(),
            description: "demo".into(),
            tags: Vec::new(),
            fields: BTreeMap::new(),
            body: "body".into(),
            modified: None,
            size: None,
            fingerprint: crate::asset::Fingerprint::default(),
        }
    }

    fn sample_run(at: u64) -> RunRecord {
        RunRecord {
            at,
            kind: Kind::Skill,
            name: "demo".into(),
            asset_path: "/tmp/demo/SKILL.md".into(),
            model: "test/model".into(),
            prompt_hash: "hash".into(),
            prompt_bytes: 4,
            args: BTreeMap::new(),
            user_message: "hi".into(),
            response: "hello".into(),
            prompt_tokens: Some(3),
            completion_tokens: Some(2),
            total_tokens: Some(5),
            latency_ms: 12,
            ttft_ms: Some(3),
            status: "completed".into(),
            error: None,
        }
    }

    #[test]
    fn records_and_lists_runs() {
        let root = tempfile::tempdir().unwrap();
        let run = sample_run(10);
        record(root.path(), &asset(), run.clone()).unwrap();
        let mut second = run.clone();
        second.at = 20;
        record(root.path(), &asset(), second).unwrap();
        let runs = list(root.path(), &asset()).unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].at, 20);
        assert_eq!(runs[1].at, 10);
    }

    #[test]
    fn concurrent_records_with_the_same_timestamp_all_survive() {
        let root = tempfile::tempdir().unwrap();
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let root = root.path().to_path_buf();
                let asset = asset();
                std::thread::spawn(move || record(&root, &asset, sample_run(1234)).unwrap())
            })
            .collect();
        let paths: std::collections::HashSet<PathBuf> = handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect();
        assert_eq!(paths.len(), 8);
        assert_eq!(list(root.path(), &asset()).unwrap().len(), 8);
    }
}
