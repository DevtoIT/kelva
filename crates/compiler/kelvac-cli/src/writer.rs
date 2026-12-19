use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const TRACKING_FILE_NAME: &str = ".kelva-generated.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteOutcome {
    Written,
    Unchanged,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct GeneratedTrackingManifest {
    files: Vec<String>,
}

pub fn write_if_changed(path: &Path, content: &[u8]) -> io::Result<WriteOutcome> {
    if let Ok(existing) = fs::read(path)
        && existing == content
    {
        return Ok(WriteOutcome::Unchanged);
    }

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    fs::write(path, content)?;
    Ok(WriteOutcome::Written)
}

pub fn canonical_or_self(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn sync_generated_files(out_dir: &Path, current_paths: &[PathBuf]) -> io::Result<()> {
    if !out_dir.is_dir() {
        return Ok(());
    }

    let canon_out_dir = canonical_or_self(out_dir);
    let mut current_rel: BTreeSet<String> = BTreeSet::new();
    for path in current_paths {
        let canon = canonical_or_self(path);
        if let Ok(rel) = canon.strip_prefix(&canon_out_dir) {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if !rel_str.is_empty() && rel_str != TRACKING_FILE_NAME {
                current_rel.insert(rel_str);
            }
        }
    }

    let tracking_path = out_dir.join(TRACKING_FILE_NAME);
    let previous: GeneratedTrackingManifest = fs::read(&tracking_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();

    for old_rel in previous.files {
        if current_rel.contains(&old_rel) || old_rel == TRACKING_FILE_NAME {
            continue;
        }
        let Ok(validated_rel) = kelvac_ir::validate_output_path(&old_rel) else {
            continue;
        };
        let target = out_dir.join(validated_rel);
        if !canonical_or_self(&target).starts_with(&canon_out_dir) {
            continue;
        }
        if target.is_file() {
            match fs::remove_file(&target) {
                Ok(()) => prune_empty_parents(target.parent(), &canon_out_dir),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
    }

    let next_manifest = GeneratedTrackingManifest {
        files: current_rel.into_iter().collect(),
    };
    let bytes = serde_json::to_vec_pretty(&next_manifest).map_err(io::Error::other)?;
    write_if_changed(&tracking_path, &bytes)?;

    Ok(())
}

fn prune_empty_parents(mut dir: Option<&Path>, stop_dir: &Path) {
    while let Some(d) = dir {
        let canon = canonical_or_self(d);
        if canon == stop_dir || !canon.starts_with(stop_dir) {
            break;
        }
        let is_empty = fs::read_dir(d).is_ok_and(|mut entries| entries.next().is_none());
        if !is_empty {
            break;
        }
        if fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}
