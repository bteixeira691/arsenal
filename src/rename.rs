//! Asset rename orchestration: filesystem rename, frontmatter update, and
//! history continuity across the old and new paths.

use std::path::{Path, PathBuf};

use crate::asset::{self, Asset, Kind, RenameError};
use crate::config::HistoryCfg;
use crate::history;

#[derive(Clone, Debug)]
pub struct Outcome {
    pub kind: Kind,
    pub old_name: String,
    pub name: String,
    pub old_path: PathBuf,
    pub path: PathBuf,
    pub history: Option<String>,
}

/// Rename an asset within its source root and migrate its snapshot history to
/// the new path. History failures are reported in the result but do not undo
/// the filesystem rename.
pub fn rename(
    asset: &Asset,
    new_name: &str,
    history_root: &Path,
    cfg: &HistoryCfg,
) -> Result<Outcome, RenameError> {
    let bundle = asset.is_bundle();
    let before = history::snapshot_before_write(history_root, &asset.path, bundle, "rename", cfg);
    let renamed = asset::rename_asset(asset, new_name)?;
    let mut note = before;
    match history::migrate(history_root, &renamed.old_path, &renamed.path, bundle) {
        Ok(count) if count > 0 => {
            let migrated = format!("migrated {count} version(s)");
            note = Some(match note {
                Some(existing) => format!("{existing}; {migrated}"),
                None => migrated,
            });
        }
        Ok(_) => {}
        Err(error) => {
            let failure = format!("history migration failed: {error:#}");
            note = Some(match note {
                Some(existing) => format!("{existing}; {failure}"),
                None => failure,
            });
        }
    }
    Ok(Outcome {
        kind: renamed.kind,
        old_name: renamed.old_name,
        name: renamed.name,
        old_path: renamed.old_path,
        path: renamed.path,
        history: note,
    })
}
