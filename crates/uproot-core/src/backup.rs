//! Backups of removed leftovers.
//!
//! Files are moved, not copied: on the same drive that takes no time and no
//! extra space. Every step is written to a journal *before* it happens, so an
//! interrupted removal can still be undone.

use crate::model::{Failure, Mode, RegLocation};
use crate::paths::{dirs, norm, size_of};
use crate::registry::{self, KeyDump, ValueDump};
use crate::{safety, services, system};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Folder for settings and backups. With administrator rights it is one that
/// other users cannot change.
pub fn data_root() -> PathBuf {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        if system::is_elevated() {
            dirs().program_data.join("Uproot")
        } else {
            dirs().local.join("Uproot")
        }
    })
    .clone()
}

/// Creates a folder that only administrators can change. One that exists as a
/// link was planted by someone else and is not used.
pub fn create_private(folder: &Path) -> Result<()> {
    fs::create_dir_all(folder)?;
    if crate::paths::is_reparse_point(folder) {
        bail!("{} is a link", folder.display());
    }
    if system::is_elevated() {
        // Drives formatted as FAT have no permissions.
        let _ = system::restrict_to_admins(folder);
    }
    Ok(())
}

fn backups_root() -> PathBuf {
    data_root().join("Backups")
}

/// Where files of a drive are kept: moving between drives would mean copying.
fn store_root(drive_of: &Path, id: &str) -> PathBuf {
    let drive = |p: &Path| norm(p).chars().next();
    if drive(drive_of) == drive(&data_root()) {
        backups_root().join(id).join("files")
    } else {
        let letter = drive(drive_of).unwrap_or('c');
        PathBuf::from(format!("{letter}:\\Uproot.Backups")).join(id)
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: String,
    pub program: String,
    pub version: String,
    pub mode: Mode,
    /// Seconds since 1970.
    pub created: u64,
    #[serde(default)]
    pub size_bytes: u64,
    #[serde(default)]
    pub items: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub enum Entry {
    Path {
        original: PathBuf,
        stored: PathBuf,
    },
    Key {
        key: RegLocation,
        dump: KeyDump,
    },
    Value {
        key: RegLocation,
        value: ValueDump,
    },
    PathEntry {
        key: RegLocation,
        entry: String,
        position: usize,
    },
    Service {
        key: RegLocation,
        dump: KeyDump,
    },
    Task {
        name: String,
        xml: PathBuf,
    },
}

pub struct Journal {
    pub manifest: Manifest,
    folder: PathBuf,
    file: fs::File,
    stored: usize,
}

impl Journal {
    pub fn create(program: &str, version: &str, mode: Mode) -> Result<Self> {
        create_private(&data_root())?;
        create_private(&backups_root())?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?;
        let id = format!("{}-{:03}", now.as_secs(), now.subsec_millis());
        let folder = backups_root().join(&id);
        fs::create_dir(&folder)?;
        let journal = Self {
            manifest: Manifest {
                id,
                program: program.to_string(),
                version: version.to_string(),
                mode,
                created: now.as_secs(),
                size_bytes: 0,
                items: 0,
            },
            file: fs::File::create(folder.join("journal.jsonl"))?,
            folder,
            stored: 0,
        };
        journal.save()?;
        Ok(journal)
    }

    pub fn save(&self) -> Result<()> {
        let json = serde_json::to_vec_pretty(&self.manifest)?;
        fs::write(self.folder.join("manifest.json"), json)?;
        Ok(())
    }

    /// Must succeed before the matching change is made.
    pub fn record(&mut self, entry: &Entry) -> Result<()> {
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.sync_data()?;
        self.manifest.items += 1;
        Ok(())
    }

    /// A fresh place for a file or folder, on the same drive as the original.
    pub fn slot(&mut self, original: &Path) -> Result<PathBuf> {
        let root = store_root(original, &self.manifest.id);
        if !root.exists() {
            if !root.starts_with(&self.folder) {
                create_private(root.parent().context("no parent")?)?;
            }
            fs::create_dir_all(&root)?;
        }
        self.stored += 1;
        Ok(root.join(self.stored.to_string()))
    }

    /// Removes the backup again when nothing was put into it.
    pub fn discard_if_empty(self) -> bool {
        if self.manifest.items > 0 {
            return false;
        }
        let folder = self.folder.clone();
        drop(self);
        fs::remove_dir_all(folder).is_ok()
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_digit() || c == '-')
}

fn read_manifest(folder: &Path) -> Option<Manifest> {
    let manifest: Manifest =
        serde_json::from_slice(&fs::read(folder.join("manifest.json")).ok()?).ok()?;
    let matches = folder.file_name()?.to_string_lossy() == manifest.id.as_str();
    (valid_id(&manifest.id) && matches).then_some(manifest)
}

/// All backups, newest first.
pub fn list() -> Vec<Manifest> {
    let mut out: Vec<Manifest> = fs::read_dir(backups_root())
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| read_manifest(&e.path()))
        .collect();
    out.sort_by_key(|m| std::cmp::Reverse(m.created));
    out
}

fn open(id: &str) -> Result<(PathBuf, Manifest)> {
    if !valid_id(id) {
        bail!("unknown backup");
    }
    let folder = backups_root().join(id);
    let manifest = read_manifest(&folder).context("unknown backup")?;
    Ok((folder, manifest))
}

fn entries(folder: &Path) -> Result<Vec<Entry>> {
    let text = fs::read_to_string(folder.join("journal.jsonl"))?;
    // A line cut off by a crash was never acted upon.
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect())
}

/// Brings everything back. The backup is deleted only if all of it worked.
pub fn restore(id: &str) -> Result<Vec<Failure>> {
    let (folder, _) = open(id)?;
    let mut failures = Vec::new();
    let mut environment = false;
    for entry in entries(&folder)?.iter().rev() {
        let (display, result) = match entry {
            Entry::Path { original, stored } => (
                original.to_string_lossy().into_owned(),
                restore_path(stored, original),
            ),
            Entry::Key { key, dump } | Entry::Service { key, dump } => {
                (key.display(), dump.write(key))
            }
            Entry::Value { key, value } => (
                format!("{} → {}", key.display(), value.name),
                restore_value(key, value),
            ),
            Entry::PathEntry {
                key,
                entry,
                position,
            } => {
                environment = true;
                (
                    format!("PATH → {entry}"),
                    crate::remove::insert_path_entry(key, entry, *position),
                )
            }
            Entry::Task { name, xml } => (name.clone(), services::create_task(name, xml)),
        };
        if let Err(e) = result {
            failures.push(Failure {
                display,
                error: format!("{e:#}"),
            });
        }
    }
    if environment {
        crate::shell::announce_environment_change();
    }
    if failures.is_empty() {
        delete(id)?;
    }
    Ok(failures)
}

fn restore_value(key: &RegLocation, value: &ValueDump) -> Result<()> {
    let opened = registry::open_write(key)?;
    if opened.get_raw_value(&value.name).is_err() {
        value.write(&opened)?;
    }
    Ok(())
}

fn restore_path(stored: &Path, original: &Path) -> Result<()> {
    if fs::symlink_metadata(stored).is_err() {
        // Never moved, or already restored.
        return Ok(());
    }
    safety::check_path(original)?;
    if let Some(parent) = original.parent() {
        fs::create_dir_all(parent)?;
    }
    merge(stored, original)
}

/// Moves back without overwriting what has been created in the meantime.
fn merge(from: &Path, to: &Path) -> Result<()> {
    let exists = fs::symlink_metadata(to).is_ok();
    if !exists {
        return fs::rename(from, to).with_context(|| format!("cannot restore {}", to.display()));
    }
    let both_folders = from.is_dir()
        && to.is_dir()
        && !crate::paths::is_reparse_point(from)
        && !crate::paths::is_reparse_point(to);
    if !both_folders {
        bail!("{} exists again", to.display());
    }
    let mut first_error = None;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        if let Err(e) = merge(&entry.path(), &to.join(entry.file_name())) {
            first_error.get_or_insert(e);
        }
    }
    match first_error {
        Some(e) => Err(e),
        None => Ok(fs::remove_dir(from)?),
    }
}

/// Deletes a backup for good, which frees its disk space.
pub fn delete(id: &str) -> Result<()> {
    let (folder, _) = open(id)?;
    let mut stores: Vec<PathBuf> = entries(&folder)
        .unwrap_or_default()
        .iter()
        .filter_map(|e| match e {
            Entry::Path { original, .. } => Some(store_root(original, id)),
            _ => None,
        })
        .filter(|root| !root.starts_with(&folder))
        .collect();
    stores.sort();
    stores.dedup();
    for store in stores {
        delete_tree(&store)?;
        if let Some(parent) = store.parent() {
            // Goes only when it holds no other backup.
            let _ = fs::remove_dir(parent);
        }
    }
    delete_tree(&folder)
}

/// Deletes a folder of ours, including read-only and locked-down files.
/// Links inside are removed, not followed.
fn delete_tree(folder: &Path) -> Result<()> {
    if !folder.exists() || fs::remove_dir_all(folder).is_ok() {
        return Ok(());
    }
    unlock_tree(folder);
    fs::remove_dir_all(folder).with_context(|| format!("cannot delete {}", folder.display()))
}

fn unlock_tree(path: &Path) {
    if crate::paths::is_reparse_point(path) {
        return;
    }
    if system::is_elevated() {
        let _ = system::force_access(path);
    }
    system::clear_attributes(path);
    for entry in fs::read_dir(path).into_iter().flatten().flatten() {
        unlock_tree(&entry.path());
    }
}

/// Deletes backups older than `days`; zero keeps them forever.
pub fn expire(days: u32) {
    if days == 0 {
        return;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    for manifest in list() {
        if now.saturating_sub(manifest.created) > u64::from(days) * 86_400 {
            let _ = delete(&manifest.id);
        }
    }
}

/// Disk space taken by all backups.
pub fn total_size() -> u64 {
    let drives = ('a'..='z').map(|c| PathBuf::from(format!("{c}:\\Uproot.Backups")));
    size_of(&backups_root())
        + drives
            .filter(|p| p.exists())
            .map(|p| size_of(&p))
            .sum::<u64>()
}
