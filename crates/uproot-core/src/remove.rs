//! Removes leftovers. Everything goes to a backup first.

use crate::backup::{Entry, Journal};
use crate::fingerprint::Fingerprint;
use crate::model::*;
use crate::registry::{self, KeyDump, ValueDump};
use crate::{backup, process, safety, scan, services, shell, system};
use anyhow::{bail, Context, Result};
use std::fs;
use std::path::{Path, PathBuf};
use winreg::types::{FromRegValue, ToRegValue};

#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub mode: Mode,
    /// Delete for good at the end, instead of keeping the backup.
    pub permanent: bool,
    /// Leave saved games, documents and the like where they are.
    pub keep_personal: bool,
}

/// Removes the given items. One that fails never stops the others.
pub fn remove(
    print: &Fingerprint,
    items: &[Leftover],
    options: Options,
    progress: impl Fn(usize, usize),
) -> Result<RemovalReport> {
    let force = options.mode == Mode::Eradicate;
    if force {
        system::enable_privileges();
        process::end_processes_in(&print.folders);
    }
    let program = &print.program;
    let mut journal = Journal::create(&program.name, &program.version, options.mode)
        .context("cannot create the backup, so nothing was removed")?;
    let mut report = RemovalReport::default();

    // Services and tasks first: they hold files and could start the program again.
    let mut order: Vec<&Leftover> = items.iter().collect();
    order.sort_by_key(|item| match item.target {
        Target::Service { .. } => 0,
        Target::Task { .. } => 1,
        Target::RegKey { .. } | Target::RegValue { .. } | Target::PathEntry { .. } => 2,
        Target::Path { .. } => 3,
    });
    let total = order.len();
    let mut environment = false;
    for (done, item) in order.into_iter().enumerate() {
        progress(done, total);
        environment |= matches!(item.target, Target::PathEntry { .. });
        let keep: &[PathBuf] = if options.keep_personal {
            &item.personal_paths
        } else {
            &[]
        };
        match remove_one(&item.target, force, keep, &mut journal) {
            Ok(false) => {
                report.removed += 1;
                report.size_bytes += item.size_bytes;
                if !keep.is_empty() {
                    report.size_bytes -= item.personal_bytes.min(item.size_bytes);
                    report.kept.extend(item.personal.clone());
                }
            }
            Ok(true) => report.after_restart.push(item.display.clone()),
            Err(e) => report.failed.push(Failure {
                display: item.display.clone(),
                error: format!("{e:#}"),
            }),
        }
    }
    progress(total, total);
    if environment {
        shell::announce_environment_change();
    }

    journal.manifest.size_bytes = report.size_bytes;
    journal.save()?;
    let id = journal.manifest.id.clone();
    if journal.discard_if_empty() {
        return Ok(report);
    }
    // Files that move at the next restart still need their place in the backup.
    if options.permanent && report.after_restart.is_empty() && backup::delete(&id).is_ok() {
        return Ok(report);
    }
    report.backup_id = Some(id);
    Ok(report)
}

/// `true` when the next restart completes it.
fn remove_one(
    target: &Target,
    force: bool,
    keep: &[PathBuf],
    journal: &mut Journal,
) -> Result<bool> {
    match target {
        Target::Path { path, .. } => {
            safety::check_path(path)?;
            if fs::symlink_metadata(path).is_err() {
                return Ok(false);
            }
            let stored = journal.slot(path)?;
            journal.record(&Entry::Path {
                original: path.clone(),
                stored: stored.clone(),
            })?;
            let mut mover = Mover {
                force,
                keep,
                after_restart: false,
                failed: None,
            };
            mover.take(path, &stored);
            match mover.failed {
                Some(e) => Err(e),
                None => Ok(mover.after_restart),
            }
        }
        Target::RegKey { key } => {
            safety::check_reg_key(key)?;
            if !registry::exists(key) {
                return Ok(false);
            }
            let dump = KeyDump::read(key)?;
            journal.record(&Entry::Key {
                key: key.clone(),
                dump,
            })?;
            registry::delete_key(key)?;
            Ok(false)
        }
        Target::RegValue { key, name } => {
            safety::check_reg_value(key)?;
            let opened = registry::open_write(key)?;
            let Ok(value) = opened.get_raw_value(name) else {
                return Ok(false);
            };
            journal.record(&Entry::Value {
                key: key.clone(),
                value: ValueDump::new(name, &value),
            })?;
            opened.delete_value(name)?;
            Ok(false)
        }
        Target::PathEntry { key, entry } => {
            remove_path_entry(key, entry, journal)?;
            Ok(false)
        }
        Target::Service { name } => {
            if name.is_empty() || name.contains(['\\', '/']) {
                bail!("not a service name");
            }
            let key = RegLocation::new(Hive::Hklm, services::SERVICES).child(name);
            let dump = KeyDump::read(&key)?;
            journal.record(&Entry::Service { key, dump })?;
            services::delete(name)
        }
        Target::Task { name, file } => {
            let copy = journal.slot(&backup::data_root())?.with_extension("xml");
            fs::copy(file, &copy)?;
            journal.record(&Entry::Task {
                name: name.clone(),
                xml: copy,
            })?;
            services::delete_task(name)?;
            Ok(false)
        }
    }
}

/// Moves a file or folder into the backup, piece by piece if it has to be.
struct Mover<'a> {
    force: bool,
    /// What is not to be moved, and neither are the folders around it.
    keep: &'a [PathBuf],
    after_restart: bool,
    failed: Option<anyhow::Error>,
}

impl Mover<'_> {
    fn take(&mut self, from: &Path, to: &Path) {
        if self.keep.iter().any(|k| from.starts_with(k)) {
            return;
        }
        if self.holds_kept(from) {
            if self.force {
                let _ = system::force_access(from);
            }
            return self.take_folder(from, to);
        }
        // A folder with an open file inside cannot be moved as a whole.
        if fs::rename(from, to).is_ok() {
            return;
        }
        system::clear_attributes(from);
        if self.force {
            let _ = system::force_access(from);
        }
        if fs::rename(from, to).is_ok() {
            return;
        }
        let is_folder = fs::symlink_metadata(from).is_ok_and(|m| m.is_dir());
        if is_folder && !crate::paths::is_reparse_point(from) {
            self.take_folder(from, to);
        } else {
            self.take_file(from, to);
        }
    }

    fn holds_kept(&self, folder: &Path) -> bool {
        self.keep.iter().any(|k| k.starts_with(folder))
    }

    fn take_folder(&mut self, from: &Path, to: &Path) {
        let entries = fs::create_dir_all(to).and_then(|()| fs::read_dir(from));
        match entries {
            Ok(entries) => {
                for entry in entries.flatten() {
                    self.take(&entry.path(), &to.join(entry.file_name()));
                }
            }
            Err(e) => return self.fail(from, e.into()),
        }
        if self.holds_kept(from) {
            return;
        }
        if let Err(e) = fs::remove_dir(from) {
            // Empty after the restart, when the files inside have been moved.
            if self.after_restart && system::move_after_restart(from, None).is_ok() {
                return;
            }
            self.fail(from, e.into());
        }
    }

    fn take_file(&mut self, from: &Path, to: &Path) {
        if self.force && process::release_file(from) > 0 && fs::rename(from, to).is_ok() {
            return;
        }
        match fs::rename(from, to) {
            Ok(()) => {}
            Err(_) if system::move_after_restart(from, Some(to)).is_ok() => {
                self.after_restart = true
            }
            Err(e) => self.fail(from, e.into()),
        }
    }

    fn fail(&mut self, path: &Path, error: anyhow::Error) {
        if self.failed.is_none() {
            self.failed = Some(error.context(path.display().to_string()));
        }
    }
}

// ------------------------------------------------------ the Path variable

fn is_path_variable(key: &RegLocation) -> bool {
    scan::path_variable_keys().contains(key)
}

/// Changes the variable but keeps its type, so `%SystemRoot%` stays working.
fn edit_path(key: &RegLocation, edit: impl FnOnce(&mut Vec<String>) -> Result<bool>) -> Result<()> {
    if !is_path_variable(key) {
        bail!("not an environment key");
    }
    let opened = registry::open_write(key)?;
    let old = opened.get_raw_value("Path")?;
    let text = String::from_reg_value(&old)?;
    let mut parts: Vec<String> = text.split(';').map(str::to_string).collect();
    if edit(&mut parts)? {
        let joined = parts.join(";");
        let mut new = joined.to_reg_value();
        new.vtype = old.vtype.clone();
        opened.set_raw_value("Path", &new)?;
    }
    Ok(())
}

fn remove_path_entry(key: &RegLocation, entry: &str, journal: &mut Journal) -> Result<()> {
    edit_path(key, |parts| {
        let Some(position) = parts.iter().position(|p| p == entry) else {
            return Ok(false);
        };
        journal.record(&Entry::PathEntry {
            key: key.clone(),
            entry: entry.to_string(),
            position,
        })?;
        parts.remove(position);
        Ok(true)
    })
}

pub(crate) fn insert_path_entry(key: &RegLocation, entry: &str, position: usize) -> Result<()> {
    edit_path(key, |parts| {
        if parts.iter().any(|p| p == entry) {
            return Ok(false);
        }
        parts.insert(position.min(parts.len()), entry.to_string());
        Ok(true)
    })
}
