//! Looks for what a program left behind. Only reads, never changes anything.

use crate::fingerprint::{Fingerprint, Registered};
use crate::model::*;
use crate::names::normalize;
use crate::paths::{dirs, mentioned_path, norm, size_of, within};
use crate::registry::{self, text};
use crate::{appx, inventory, personal, safety, services, shell};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use winreg::enums::{KEY_READ, KEY_WOW64_64KEY};
use winreg::types::FromRegValue;
use winreg::RegKey;

struct Found {
    target: Target,
    category: Category,
    confidence: Confidence,
    reason: Reason,
    shared_with: Option<String>,
}

/// What the program has registered to be opened with, while it is installed.
pub(crate) fn registered(print: &Fingerprint) -> Registered {
    let classes: Vec<RegLocation> = Scanner::new(print)
        .classes()
        .into_iter()
        .filter_map(|f| match f.target {
            Target::RegKey { key } => Some(key),
            _ => None,
        })
        .collect();
    let names = class_names(&classes);
    if names.is_empty() {
        return Registered::default();
    }
    let mut extensions = Vec::new();
    for hive in [Hive::Hkcu, Hive::Hklm] {
        let root = RegLocation::new(hive, "SOFTWARE\\Classes");
        for name in subkeys(&root).into_iter().filter(|n| n.starts_with('.')) {
            let key = root.child(&name);
            if opened_with(&key).iter().any(|c| names.contains(c)) {
                extensions.push(key);
            }
        }
    }
    Registered {
        classes,
        extensions,
    }
}

/// Names directly below `Classes`, in lower case.
fn class_names(classes: &[RegLocation]) -> HashSet<String> {
    classes
        .iter()
        .filter_map(|key| {
            let path = key.path.to_lowercase();
            let name = path.strip_prefix("software\\classes\\")?;
            (!name.contains('\\')).then(|| name.to_string())
        })
        .collect()
}

/// The classes that an extension names, in lower case.
fn opened_with(extension: &RegLocation) -> Vec<String> {
    let mut out = value_names(&extension.child("OpenWithProgids"));
    if let Ok(key) = registry::open(extension) {
        out.push(text(&key, ""));
    }
    out.retain(|name| !name.is_empty());
    out.iter().map(|name| name.to_lowercase()).collect()
}

pub fn scan(print: &Fingerprint, mode: Mode) -> Vec<Leftover> {
    let mut print = print.clone();
    print.neighbours.retain(|n| !n.is_gone());
    let print = &print;
    let files = std::thread::scope(|scope| {
        let files = scope.spawn(|| Scanner::new(print).files());
        let classes = scope.spawn(|| Scanner::new(print).classes());
        let mut found = Scanner::new(print).registry();
        found.extend(classes.join().unwrap_or_default());
        found.extend(Scanner::new(print).services_and_tasks());
        let mut all = files.join().unwrap_or_default();
        all.extend(found);
        all
    });
    let installed = print.executable_paths.iter().any(|e| e.exists());
    finish(files, mode, installed)
}

/// Drops refused, duplicate and nested items, then measures the rest.
fn finish(mut found: Vec<Found>, mode: Mode, installed: bool) -> Vec<Leftover> {
    found.retain(|f| {
        f.confidence >= mode.threshold()
            && match &f.target {
                Target::Path { path, .. } => safety::check_path(path).is_ok(),
                Target::RegKey { key } => safety::check_reg_key(key).is_ok(),
                Target::RegValue { key, .. } => safety::check_reg_value(key).is_ok(),
                _ => true,
            }
    });
    // Strongest evidence first, so that it wins over weaker duplicates.
    found.sort_by(|a, b| {
        b.confidence
            .cmp(&a.confidence)
            .then(a.category.cmp(&b.category))
            .then_with(|| display(&a.target).cmp(&display(&b.target)))
    });
    let mut seen = HashSet::new();
    found.retain(|f| seen.insert(display(&f.target).to_lowercase()));

    // An item inside a folder or key that is listed with at least the same
    // confidence goes away with it.
    let containers: Vec<(String, Confidence, bool)> = found
        .iter()
        .filter(|f| {
            matches!(
                f.target,
                Target::Path { is_dir: true, .. } | Target::RegKey { .. }
            )
        })
        .map(|f| {
            (
                display(&f.target).to_lowercase(),
                f.confidence,
                is_preselected(f),
            )
        })
        .collect();
    // So does anything inside a container that is itself preselected, whatever
    // its own confidence: otherwise its size would count twice.
    found.retain(|f| {
        if !matches!(f.target, Target::Path { .. } | Target::RegKey { .. }) {
            return true;
        }
        let key = display(&f.target).to_lowercase();
        !containers.iter().any(|(c, confidence, preselected)| {
            *c != key && (*preselected || *confidence >= f.confidence) && within(&key, c)
        })
    });

    let workers = std::thread::available_parallelism().map_or(4, |n| n.get());
    let measured: Vec<(u64, Vec<PathBuf>)> = std::thread::scope(|scope| {
        let found = &found;
        let chunk = found.len().div_ceil(workers).max(1);
        let handles: Vec<_> = found
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || {
                    part.iter()
                        .map(|f| match &f.target {
                            Target::Path { path, is_dir: true } => {
                                (size_of(path), personal::find_all(path, installed))
                            }
                            Target::Path { path, .. } => (size_of(path), Vec::new()),
                            _ => (0, Vec::new()),
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().unwrap_or_default())
            .collect()
    });

    found
        .into_iter()
        .zip(measured)
        .enumerate()
        .map(|(i, (f, (size_bytes, personal)))| {
            let personal_bytes = personal.iter().map(|p| size_of(p)).sum();
            Leftover {
                id: i as u32,
                category: f.category,
                display: display(&f.target),
                // Where there is nothing but the user's own work, it is not a leftover.
                preselected: is_preselected(&f)
                    && (personal.is_empty() || size_bytes > personal_bytes),
                size_bytes,
                personal: personal.first().map(|p| p.to_string_lossy().into_owned()),
                personal_bytes,
                personal_paths: personal,
                confidence: f.confidence,
                reason: f.reason,
                shared_with: f.shared_with,
                target: f.target,
            }
        })
        .collect()
}

fn is_preselected(found: &Found) -> bool {
    found.confidence >= Confidence::Likely && found.shared_with.is_none()
}

pub fn display(target: &Target) -> String {
    match target {
        Target::Path { path, .. } => path.to_string_lossy().into_owned(),
        Target::RegKey { key } => key.display(),
        Target::RegValue { key, name } if name.is_empty() => {
            format!("{} → (Default)", key.display())
        }
        Target::RegValue { key, name } => format!("{} → {name}", key.display()),
        Target::PathEntry { entry, .. } => format!("PATH → {entry}"),
        Target::Service { name } => name.clone(),
        Target::Task { name, .. } => name.clone(),
    }
}

struct Scanner<'a> {
    print: &'a Fingerprint,
    folders: Vec<String>,
    /// Another program in the very same folder, such as a second language of
    /// Office. What points to that folder may then be needed by both.
    co_owner: Option<String>,
    found: Vec<Found>,
}

impl<'a> Scanner<'a> {
    fn new(print: &'a Fingerprint) -> Self {
        let folders = print.folder_keys();
        Self {
            co_owner: print
                .neighbours
                .iter()
                .find(|n| n.folder.as_ref().is_some_and(|f| folders.contains(f)))
                .map(|n| n.name.clone()),
            folders,
            print,
            found: Vec::new(),
        }
    }

    fn add(&mut self, target: Target, category: Category, confidence: Confidence, reason: Reason) {
        let shared_with = self
            .co_owner
            .clone()
            .filter(|_| reason == Reason::PointsToProgram);
        self.found.push(Found {
            target,
            category,
            confidence: if shared_with.is_some() {
                Confidence::Possible
            } else {
                confidence
            },
            reason,
            shared_with,
        });
    }

    /// Adds something found by its name, unless another program has the better claim.
    fn add_by_name(&mut self, target: Target, category: Category, hit: (Confidence, Reason)) {
        let name = match &target {
            Target::Path { path, .. } => path.file_name().map(|n| n.to_string_lossy().into_owned()),
            Target::RegKey { key } => key.path.rsplit('\\').next().map(str::to_string),
            _ => None,
        };
        let key = normalize(&name.unwrap_or_default());
        let path = match &target {
            Target::Path { path, .. } => Some(norm(path)),
            _ => None,
        };
        let claim = self.print.neighbours.iter().find(|n| {
            n.aliases.contains(&key)
                || matches!((&path, &n.folder), (Some(p), Some(f)) if within(f, p) || within(p, f))
        });
        let shared_with = claim
            .map(|n| n.name.clone())
            .or_else(|| self.print.twin.clone());
        self.found.push(Found {
            target,
            category,
            confidence: if shared_with.is_some() {
                Confidence::Possible
            } else {
                hit.0
            },
            reason: hit.1,
            shared_with,
        });
    }

    /// Whether a file belongs to the program because of where it is.
    fn owns(&self, path: &str) -> bool {
        self.folders.iter().any(|f| within(path, f))
            // Unless it belongs to another program installed further inside.
            && !self.print.neighbours.iter().any(|n| {
                n.folder.as_ref().is_some_and(|nf| {
                    within(path, nf) && !self.folders.iter().any(|f| within(f, nf))
                })
            })
    }

    fn owns_mentioned(&self, value: &str) -> bool {
        mentioned_path(value).is_some_and(|path| self.owns(&path))
    }

    fn match_name(&self, name: &str) -> Option<(Confidence, Reason)> {
        let key = normalize(name);
        let len = key.chars().count();
        if len < 3 {
            return None;
        }
        if self.print.aliases.contains(&key) {
            // Three letters are only convincing if the program file says so too.
            let confidence = if len >= 4 || self.print.executables.contains(&format!("{key}.exe")) {
                Confidence::Likely
            } else {
                Confidence::Possible
            };
            return Some((confidence, Reason::NameMatch));
        }
        if self.print.hints.contains(&key) {
            let confidence =
                if len >= 5 || len == 4 && self.print.executables.contains(&format!("{key}.exe")) {
                    Confidence::Likely
                } else {
                    Confidence::Possible
                };
            return Some((confidence, Reason::NameMatch));
        }
        self.print
            .aliases
            .iter()
            .any(|a| a.chars().count() >= 6 && key.starts_with(a.as_str()))
            .then_some((Confidence::Possible, Reason::SimilarName))
    }

    fn is_named(&self, name: &str) -> bool {
        self.print.aliases.contains(&normalize(name))
    }

    fn is_neighbour(&self, name: &str) -> bool {
        let key = normalize(name);
        self.print
            .neighbours
            .iter()
            .any(|n| n.aliases.contains(&key))
    }

    fn is_publisher(&self, name: &str) -> bool {
        let key = normalize(name);
        self.print.publishers.contains(&key)
    }

    /// No other installed program comes from this publisher.
    fn publisher_is_alone(&self) -> bool {
        !self.print.neighbours.iter().any(|n| {
            n.publishers
                .iter()
                .any(|p| self.print.publishers.contains(p))
        })
    }

    // ---------------------------------------------------------------- files

    fn files(mut self) -> Vec<Found> {
        shell::init_com();
        self.install_folders();
        self.data_folders();
        self.shortcuts();
        self.traces();
        self.found
    }

    fn install_folders(&mut self) {
        for (folder, key) in self.print.folders.iter().zip(self.folders.clone()) {
            if !folder.exists() {
                continue;
            }
            // Other programs inside (Steam and its games), or in the same folder.
            let guest = self
                .print
                .neighbours
                .iter()
                .find(|n| n.folder.as_ref().is_some_and(|f| within(f, &key)))
                .map(|n| n.name.clone());
            // Someone may have installed a program right among their documents.
            let personal = dirs().user_content.iter().any(|c| within(&key, &norm(c)));
            self.found.push(Found {
                target: Target::Path {
                    path: folder.clone(),
                    is_dir: folder.is_dir(),
                },
                category: Category::Files,
                confidence: if guest.is_some() || personal {
                    Confidence::Possible
                } else {
                    Confidence::Certain
                },
                reason: Reason::InstallFolder,
                shared_with: guest,
            });
        }
        if let Some(folder) = self
            .print
            .program
            .package_family
            .as_deref()
            .and_then(appx::data_folder)
            .filter(|f| f.exists())
        {
            self.add(
                Target::Path {
                    path: folder,
                    is_dir: true,
                },
                Category::Files,
                Confidence::Certain,
                Reason::InstallFolder,
            );
        }
    }

    fn data_folders(&mut self) {
        let d = dirs();
        let mut roots: Vec<PathBuf> = d.program_files.clone();
        roots.extend(d.common_files.iter().cloned());
        roots.extend([
            d.program_data.clone(),
            d.roaming.clone(),
            d.local.clone(),
            d.local_low.clone(),
            d.local.join("Programs"),
            d.temp.clone(),
        ]);
        let store = d.local.join("VirtualStore");
        roots.push(store.join("ProgramData"));
        for pf in &d.program_files {
            if let Some(name) = pf.file_name() {
                roots.push(store.join(name));
            }
        }
        for root in roots {
            self.look_in(&root);
        }
        // Settings folders such as `.foo` in the user profile.
        for (path, name) in subfolders(&d.profile) {
            if let Some(hit) = name.strip_prefix('.').and_then(|n| self.match_name(n)) {
                self.add_by_name(Target::Path { path, is_dir: true }, Category::Files, hit);
            }
        }
    }

    fn look_in(&mut self, root: &Path) {
        for (path, name) in subfolders(root) {
            if let Some(hit) = self.match_name(&name) {
                // "Acme" by Acme: if Acme has more programs, look only inside.
                if !self.is_publisher(&name) || self.publisher_is_alone() {
                    let alive =
                        self.print.by_name && !inventory::executables(&path, 4, 1).is_empty();
                    let hit = if alive {
                        (Confidence::Possible, Reason::HoldsProgram)
                    } else {
                        hit
                    };
                    let target = Target::Path { path, is_dir: true };
                    self.add_by_name(target, Category::Files, hit);
                    continue;
                }
            }
            if self.print.by_name {
                // The publisher is not known, so look into every folder.
                if !self.is_neighbour(&name) && safety::check_path(&path).is_ok() {
                    for (path, name) in subfolders(&path) {
                        if self.is_named(&name) {
                            let hit = (Confidence::Possible, Reason::NameMatch);
                            let target = Target::Path { path, is_dir: true };
                            self.add_by_name(target, Category::Files, hit);
                        }
                    }
                }
                continue;
            }
            if !self.is_publisher(&name) {
                continue;
            }
            let children = subfolders(&path);
            let hits: Vec<_> = children
                .iter()
                .filter_map(|(p, n)| Some((p.clone(), self.match_name(n)?)))
                .collect();
            // Nothing but this program inside, or nothing at all any more.
            let all_match = children
                .iter()
                .all(|(p, n)| self.match_name(n).is_some() || self.owns(&norm(p)));
            for (path, hit) in hits {
                self.add_by_name(Target::Path { path, is_dir: true }, Category::Files, hit);
            }
            if self.publisher_is_alone() && !has_files(&path) {
                let confidence = if all_match {
                    Confidence::Likely
                } else {
                    Confidence::Possible
                };
                self.add_by_name(
                    Target::Path { path, is_dir: true },
                    Category::Files,
                    (confidence, Reason::PublisherFolder),
                );
            }
        }
    }

    fn shortcuts(&mut self) {
        let d = dirs();
        let pinned = d
            .roaming
            .join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
        let startups: Vec<String> = d.startups.iter().map(norm).collect();
        let places = d
            .start_menus
            .iter()
            .map(|p| (p, 3))
            .chain(d.desktops.iter().map(|p| (p, 0)))
            .chain(Some((&pinned, 0)));
        for (root, depth) in places {
            for link in shortcuts_in(root, depth) {
                let target = shell::shortcut_target(&link);
                let owned = target.as_ref().is_some_and(|t| self.owns(&norm(t)));
                let hit = if owned {
                    Some((Confidence::Certain, Reason::PointsToProgram))
                } else if target.is_some_and(|t| t.is_absolute() && !t.exists()) {
                    // A dead shortcut with the program's name.
                    let stem = link.file_stem().unwrap_or_default().to_string_lossy();
                    self.match_name(&stem)
                } else {
                    None
                };
                if let Some((confidence, reason)) = hit {
                    let category = if startups.iter().any(|s| within(&norm(&link), s)) {
                        Category::Startup
                    } else {
                        Category::Shortcuts
                    };
                    let target = Target::Path {
                        path: link,
                        is_dir: false,
                    };
                    self.add(target, category, confidence, reason);
                }
            }
        }
        for root in &d.start_menus {
            for (path, name) in subfolders(root) {
                let links = shortcuts_in(&path, 3);
                let foreign = links.iter().any(|l| {
                    shell::shortcut_target(l).is_some_and(|t| t.exists() && !self.owns(&norm(&t)))
                });
                let empty = std::fs::read_dir(&path).is_ok_and(|mut d| d.next().is_none());
                let own_empty = empty
                    && (self.match_name(&name).is_some()
                        || self.is_publisher(&name) && self.publisher_is_alone());
                let hit = if own_empty {
                    Some((Confidence::Likely, Reason::PublisherFolder))
                } else {
                    self.match_name(&name)
                };
                if let Some(hit) = hit.filter(|_| !foreign) {
                    self.add_by_name(
                        Target::Path { path, is_dir: true },
                        Category::Shortcuts,
                        hit,
                    );
                }
            }
        }
    }

    /// Crash dumps and start-up traces, named after the program's executables.
    fn traces(&mut self) {
        if self.print.executables.is_empty() {
            return;
        }
        let d = dirs();
        for (root, separator) in [
            (d.local.join("CrashDumps"), '.'),
            (d.windows.join("Prefetch"), '-'),
        ] {
            for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().to_lowercase();
                let ours = self.print.executables.iter().any(|exe| {
                    name.strip_prefix(exe.as_str())
                        .is_some_and(|rest| rest.starts_with(separator))
                });
                if ours {
                    self.add(
                        Target::Path {
                            path: entry.path(),
                            is_dir: false,
                        },
                        Category::Files,
                        Confidence::Likely,
                        Reason::PointsToProgram,
                    );
                }
            }
        }
    }

    // ------------------------------------------------------------- registry

    fn registry(mut self) -> Vec<Found> {
        self.uninstall_entry();
        self.software_keys();
        self.app_paths();
        self.value_lists();
        self.path_variables();
        self.event_sources();
        self.found
    }

    fn uninstall_entry(&mut self) {
        if let Some(reg) = self.print.program.reg.clone().filter(registry::exists) {
            self.add(
                Target::RegKey { key: reg },
                Category::Registry,
                Confidence::Certain,
                Reason::UninstallEntry,
            );
        }
        let Some(packed) = self
            .print
            .program
            .product_code
            .as_deref()
            .and_then(registry::pack_guid)
        else {
            return;
        };
        for hive in [Hive::Hklm, Hive::Hkcu] {
            for kind in ["Products", "Features"] {
                let key = RegLocation::new(
                    hive,
                    format!("SOFTWARE\\Classes\\Installer\\{kind}\\{packed}"),
                );
                self.add_installer_record(key);
            }
        }
        let users = RegLocation::new(
            Hive::Hklm,
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Installer\\UserData",
        );
        for user in registry::open(&users)
            .into_iter()
            .flat_map(|k| k.enum_keys().flatten().collect::<Vec<_>>())
        {
            self.add_installer_record(users.child(&user).child("Products").child(&packed));
        }
    }

    fn add_installer_record(&mut self, key: RegLocation) {
        if registry::exists(&key) {
            self.add(
                Target::RegKey { key },
                Category::Registry,
                Confidence::Certain,
                Reason::InstallerRecord,
            );
        }
    }

    fn software_keys(&mut self) {
        for (hive, path) in [
            (Hive::Hkcu, "Software"),
            (Hive::Hkcu, "Software\\WOW6432Node"),
            (Hive::Hklm, "SOFTWARE"),
            (Hive::Hklm, "SOFTWARE\\WOW6432Node"),
        ] {
            let root = RegLocation::new(hive, path);
            for name in subkeys(&root) {
                let key = root.child(&name);
                if safety::check_reg_key(&key).is_err() {
                    continue;
                }
                if let Some(hit) = self.match_name(&name) {
                    if !self.is_publisher(&name) || self.publisher_is_alone() {
                        self.add_by_name(Target::RegKey { key }, Category::Registry, hit);
                        continue;
                    }
                }
                if self.print.by_name {
                    if !self.is_neighbour(&name) {
                        for name in subkeys(&key) {
                            if !self.is_named(&name) {
                                continue;
                            }
                            let hit = (Confidence::Possible, Reason::NameMatch);
                            let target = Target::RegKey {
                                key: key.child(&name),
                            };
                            self.add_by_name(target, Category::Registry, hit);
                        }
                    }
                    continue;
                }
                if !self.is_publisher(&name) {
                    continue;
                }
                let children = subkeys(&key);
                let hits: Vec<_> = children
                    .iter()
                    .filter_map(|n| Some((key.child(n), self.match_name(n)?)))
                    .collect();
                // Nothing but this program inside, or nothing at all any more.
                let all_match = hits.len() == children.len()
                    && (!hits.is_empty() || value_names(&key).is_empty());
                for (key, hit) in hits {
                    self.add_by_name(Target::RegKey { key }, Category::Registry, hit);
                }
                if self.publisher_is_alone() {
                    let confidence = if all_match {
                        Confidence::Likely
                    } else {
                        Confidence::Possible
                    };
                    self.add_by_name(
                        Target::RegKey { key },
                        Category::Registry,
                        (confidence, Reason::PublisherFolder),
                    );
                }
            }
        }
    }

    fn app_paths(&mut self) {
        for (hive, path) in [
            (
                Hive::Hklm,
                "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths",
            ),
            (
                Hive::Hklm,
                "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\App Paths",
            ),
            (
                Hive::Hkcu,
                "Software\\Microsoft\\Windows\\CurrentVersion\\App Paths",
            ),
        ] {
            let root = RegLocation::new(hive, path);
            for name in subkeys(&root) {
                let key = root.child(&name);
                if self.default_points_here(&key) {
                    self.add(
                        Target::RegKey { key },
                        Category::Registry,
                        Confidence::Certain,
                        Reason::PointsToProgram,
                    );
                }
            }
        }
    }

    fn default_points_here(&self, key: &RegLocation) -> bool {
        registry::open(key).is_ok_and(|k| self.owns_mentioned(&text(&k, "")))
    }

    /// Lists in which a single value mentions the program.
    fn value_lists(&mut self) {
        const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
        const RUN_32: &str = "SOFTWARE\\WOW6432Node\\Microsoft\\Windows\\CurrentVersion\\Run";
        const APPROVED: &str =
            "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\StartupApproved";
        for (hive, path, approved) in [
            (Hive::Hkcu, RUN.to_string(), Some("Run")),
            (Hive::Hklm, RUN.to_string(), Some("Run")),
            (Hive::Hklm, RUN_32.to_string(), Some("Run32")),
            (Hive::Hkcu, format!("{RUN}Once"), None),
            (Hive::Hklm, format!("{RUN}Once"), None),
            (Hive::Hklm, format!("{RUN_32}Once"), None),
        ] {
            let key = RegLocation::new(hive, path);
            for (name, value) in text_values(&key) {
                if !self.owns_mentioned(&value) {
                    continue;
                }
                if let Some(list) = approved {
                    let state = RegLocation::new(hive, format!("{APPROVED}\\{list}"));
                    if registry::open(&state).is_ok_and(|k| k.get_raw_value(&name).is_ok()) {
                        self.add_value(state, name.clone(), Category::Startup);
                    }
                }
                self.add_value(key.clone(), name, Category::Startup);
            }
        }

        // Here the *name* of the value is the path of the program.
        for (hive, path) in [
            (
                Hive::Hkcu,
                "Software\\Classes\\Local Settings\\Software\\Microsoft\\Windows\\Shell\\MuiCache",
            ),
            (
                Hive::Hkcu,
                "Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Layers",
            ),
            (
                Hive::Hklm,
                "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Layers",
            ),
            (
                Hive::Hkcu,
                "Software\\Microsoft\\Windows NT\\CurrentVersion\\AppCompatFlags\\Compatibility Assistant\\Store",
            ),
        ] {
            let key = RegLocation::new(hive, path);
            for name in value_names(&key) {
                if self.owns_mentioned(&name) {
                    self.add_value(key.clone(), name, Category::Registry);
                }
            }
        }

        let firewall = RegLocation::new(
            Hive::Hklm,
            "SYSTEM\\CurrentControlSet\\Services\\SharedAccess\\Parameters\\FirewallPolicy\\FirewallRules",
        );
        for (name, rule) in text_values(&firewall) {
            let program = rule.split('|').find_map(|part| part.strip_prefix("App="));
            if program.is_some_and(|p| self.owns_mentioned(p)) {
                self.add_value(firewall.clone(), name, Category::Registry);
            }
        }

        for (hive, path) in [
            (Hive::Hklm, "SOFTWARE\\RegisteredApplications"),
            (Hive::Hklm, "SOFTWARE\\WOW6432Node\\RegisteredApplications"),
            (Hive::Hkcu, "Software\\RegisteredApplications"),
        ] {
            let key = RegLocation::new(hive, path);
            for (name, _) in text_values(&key) {
                if let Some((confidence, reason)) = self.match_name(&name) {
                    if confidence >= Confidence::Likely && self.print.twin.is_none() {
                        self.add(
                            Target::RegValue {
                                key: key.clone(),
                                name,
                            },
                            Category::Registry,
                            confidence,
                            reason,
                        );
                    }
                }
            }
        }
    }

    fn add_value(&mut self, key: RegLocation, name: String, category: Category) {
        self.add(
            Target::RegValue { key, name },
            category,
            Confidence::Certain,
            Reason::PointsToProgram,
        );
    }

    fn path_variables(&mut self) {
        for key in path_variable_keys() {
            let Ok(opened) = registry::open(&key) else {
                continue;
            };
            for entry in text(&opened, "Path").split(';') {
                if !entry.trim().is_empty() && self.owns_mentioned(entry) {
                    self.add(
                        Target::PathEntry {
                            key: key.clone(),
                            entry: entry.to_string(),
                        },
                        Category::Registry,
                        Confidence::Certain,
                        Reason::PointsToProgram,
                    );
                }
            }
        }
    }

    fn event_sources(&mut self) {
        let root = RegLocation::new(
            Hive::Hklm,
            "SYSTEM\\CurrentControlSet\\Services\\EventLog\\Application",
        );
        for name in subkeys(&root) {
            let key = root.child(&name);
            let ours = registry::open(&key)
                .is_ok_and(|k| self.owns_mentioned(&text(&k, "EventMessageFile")));
            if ours {
                self.add(
                    Target::RegKey { key },
                    Category::Registry,
                    Confidence::Certain,
                    Reason::PointsToProgram,
                );
            }
        }
    }

    /// File types, link types, COM classes and context menu entries.
    fn classes(mut self) -> Vec<Found> {
        if self.folders.is_empty() {
            return self.found;
        }
        for hive in [Hive::Hkcu, Hive::Hklm] {
            let root = RegLocation::new(hive, "SOFTWARE\\Classes");
            let Ok(opened) = registry::open(&root) else {
                continue;
            };
            for name in opened.enum_keys().flatten() {
                if name.starts_with('.') {
                    continue;
                }
                let ours = ["shell\\open\\command", "DefaultIcon"].iter().any(|sub| {
                    default_value(&opened, &format!("{name}\\{sub}"))
                        .is_some_and(|v| self.owns_mentioned(&v))
                });
                if ours {
                    self.add_class(root.child(&name));
                } else if self.is_named(&name) && !has_command(&opened, &name) {
                    // A link type that nothing answers to, under the exact name.
                    let target = Target::RegKey {
                        key: root.child(&name),
                    };
                    let hit = (Confidence::Likely, Reason::NameMatch);
                    self.add_by_name(target, Category::Registry, hit);
                }
            }

            let applications = root.child("Applications");
            for name in subkeys(&applications) {
                let key = applications.child(&name);
                let by_command = registry::open(&key).is_ok_and(|k| {
                    [
                        "shell\\open\\command",
                        "shell\\edit\\command",
                        "DefaultIcon",
                    ]
                    .iter()
                    .any(|sub| default_value(&k, sub).is_some_and(|v| self.owns_mentioned(&v)))
                });
                if by_command {
                    self.add_class(key);
                }
            }

            let mut com = HashSet::new();
            for list in ["CLSID", "WOW6432Node\\CLSID"] {
                let list = root.child(list);
                let Ok(opened) = registry::open(&list) else {
                    continue;
                };
                for id in opened.enum_keys().flatten() {
                    let ours = ["InprocServer32", "LocalServer32"].iter().any(|server| {
                        default_value(&opened, &format!("{id}\\{server}"))
                            .is_some_and(|v| self.owns_mentioned(&v))
                    });
                    if ours {
                        self.add_class(list.child(&id));
                        com.insert(id.to_lowercase());
                    }
                }
            }

            for place in [
                "*",
                "Directory",
                "Directory\\Background",
                "Folder",
                "Drive",
                "AllFilesystemObjects",
                "exefile",
                "lnkfile",
            ] {
                for kind in [
                    "ContextMenuHandlers",
                    "DragDropHandlers",
                    "PropertySheetHandlers",
                ] {
                    let handlers = root.child(place).child("shellex").child(kind);
                    for name in subkeys(&handlers) {
                        let key = handlers.child(&name);
                        let id = registry::open(&key)
                            .map(|k| text(&k, "").to_lowercase())
                            .unwrap_or_default();
                        if com.contains(&id) || com.contains(&name.to_lowercase()) {
                            self.add_class(key);
                        }
                    }
                }
                let verbs = root.child(place).child("shell");
                for name in subkeys(&verbs) {
                    let key = verbs.child(&name);
                    if self.default_points_here(&key.child("command")) {
                        self.add_class(key);
                    }
                }
            }
        }
        self.registered_before();
        self.found
    }

    /// What is left of entries that belonged to the program while it was there.
    fn registered_before(&mut self) {
        let before = &self.print.registered;
        let names = class_names(&before.classes);
        let mut dead = Vec::new();
        for key in before.classes.iter().filter(|k| registry::exists(k)) {
            // Another program may have taken the entry over in the meantime.
            let commands: Vec<String> = [
                "shell\\open\\command",
                "command",
                "InprocServer32",
                "LocalServer32",
            ]
            .iter()
            .filter_map(|sub| default_value(&registry::open(key).ok()?, sub))
            .filter(|c| !c.is_empty())
            .collect();
            if commands.iter().all(|c| {
                self.owns_mentioned(c) || mentioned_path(c).is_some_and(|p| !Path::new(&p).exists())
            }) {
                dead.push(Target::RegKey { key: key.clone() });
            }
        }
        for key in before.extensions.iter().filter(|k| registry::exists(k)) {
            let others = opened_with(key).iter().any(|c| !names.contains(c));
            if !others && safety::check_reg_key(key).is_ok() {
                dead.push(Target::RegKey { key: key.clone() });
                continue;
            }
            let list = key.child("OpenWithProgids");
            for name in value_names(&list) {
                if names.contains(&name.to_lowercase()) {
                    let key = list.clone();
                    dead.push(Target::RegValue { key, name });
                }
            }
            let main = registry::open(key).map(|k| text(&k, "").to_lowercase());
            if main.is_ok_and(|main| names.contains(&main)) {
                dead.push(Target::RegValue {
                    key: key.clone(),
                    name: String::new(),
                });
            }
        }
        for target in dead {
            self.add(
                target,
                Category::Registry,
                Confidence::Certain,
                Reason::PointsToProgram,
            );
        }
    }

    fn add_class(&mut self, key: RegLocation) {
        self.add(
            Target::RegKey { key },
            Category::Registry,
            Confidence::Certain,
            Reason::PointsToProgram,
        );
    }

    // --------------------------------------------------- services and tasks

    fn services_and_tasks(mut self) -> Vec<Found> {
        for service in services::list() {
            if self.owns(&service.image) {
                self.add(
                    Target::Service { name: service.name },
                    Category::Services,
                    Confidence::Certain,
                    Reason::PointsToProgram,
                );
            }
        }
        for task in services::list_tasks() {
            if task.commands.iter().any(|c| self.owns(c)) {
                self.add(
                    Target::Task {
                        name: task.name,
                        file: task.file,
                    },
                    Category::Tasks,
                    Confidence::Certain,
                    Reason::PointsToProgram,
                );
            }
        }
        self.found
    }
}

pub fn path_variable_keys() -> [RegLocation; 2] {
    [
        RegLocation::new(Hive::Hkcu, "Environment"),
        RegLocation::new(
            Hive::Hklm,
            "SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment",
        ),
    ]
}

fn subkeys(key: &RegLocation) -> Vec<String> {
    registry::open(key)
        .map(|k| k.enum_keys().flatten().collect())
        .unwrap_or_default()
}

fn default_value(key: &RegKey, sub: &str) -> Option<String> {
    key.open_subkey_with_flags(sub, KEY_READ | KEY_WOW64_64KEY)
        .ok()?
        .get_value::<String, _>("")
        .ok()
}

/// Whether the class opens with a program that exists.
fn has_command(classes: &RegKey, name: &str) -> bool {
    ["shell\\open\\command", "shell\\edit\\command", "CLSID"]
        .iter()
        .filter_map(|sub| default_value(classes, &format!("{name}\\{sub}")))
        .any(|command| mentioned_path(&command).is_none_or(|path| Path::new(&path).exists()))
}

fn text_values(key: &RegLocation) -> Vec<(String, String)> {
    let Ok(key) = registry::open(key) else {
        return Vec::new();
    };
    key.enum_values()
        .flatten()
        .filter_map(|(name, value)| Some((name, String::from_reg_value(&value).ok()?)))
        .collect()
}

fn value_names(key: &RegLocation) -> Vec<String> {
    registry::open(key)
        .map(|k| k.enum_values().flatten().map(|(name, _)| name).collect())
        .unwrap_or_default()
}

fn subfolders(root: &Path) -> Vec<(PathBuf, String)> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        // Links are left out: `AppData\Local` has junctions to other places.
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| (e.path(), e.file_name().to_string_lossy().into_owned()))
        .collect()
}

fn has_files(folder: &Path) -> bool {
    std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.file_type().is_ok_and(|t| t.is_file()))
}

fn shortcuts_in(root: &Path, depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(t) if t.is_dir() && depth > 0 => out.extend(shortcuts_in(&path, depth - 1)),
            Ok(t)
                if t.is_file()
                    && path
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("lnk")) =>
            {
                out.push(path)
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::tests::program;

    fn print(program: &Program, others: &[Program]) -> Fingerprint {
        Fingerprint::capture(program, others)
    }

    #[test]
    fn names_are_matched_with_the_right_confidence() {
        let p = program("hkcu:Acme.Rocket", "Acme Rocket 3", "Acme Inc.", None);
        let print = print(&p, &[]);
        let scanner = Scanner::new(&print);
        let level = |name| scanner.match_name(name).map(|m| m.0);
        assert_eq!(level("Acme Rocket"), Some(Confidence::Likely));
        assert_eq!(level("rocket"), Some(Confidence::Likely));
        assert_eq!(level("AcmeRocketCache"), Some(Confidence::Possible));
        assert_eq!(level("Rock"), None);
        assert_eq!(level("Sprocket"), None);
        assert!(scanner.is_publisher("ACME"));
    }

    #[test]
    fn a_game_inside_a_launcher_is_not_the_launchers() {
        let launcher = program("hklm:L", "Launcher One", "L", Some("D:\\LauncherOne"));
        let game = program(
            "hklm:G",
            "Some Game",
            "G",
            Some("D:\\LauncherOne\\common\\Some"),
        );
        let all = [launcher.clone(), game.clone()];

        let print1 = print(&launcher, &all);
        let scanner = Scanner::new(&print1);
        assert!(scanner.owns("d:\\launcherone\\launcher.exe"));
        assert!(!scanner.owns("d:\\launcherone\\common\\some\\game.exe"));

        let print2 = print(&game, &all);
        let scanner = Scanner::new(&print2);
        assert!(scanner.owns("d:\\launcherone\\common\\some\\game.exe"));
        assert!(!scanner.owns("d:\\launcherone\\launcher.exe"));
    }

    #[test]
    fn a_shared_name_is_never_preselected() {
        let a = program("hklm:A", "Foobar Editor 1", "X", Some("D:\\F1"));
        let mut b = program("hklm:B", "Foobar Editor 2", "X", Some("D:\\F2"));
        b.version = "2.0".into();
        let print = print(&a, &[a.clone(), b]);
        let mut scanner = Scanner::new(&print);
        let target = Target::Path {
            path: "D:\\Data\\Foobar Editor".into(),
            is_dir: true,
        };
        scanner.add_by_name(
            target,
            Category::Files,
            (Confidence::Likely, Reason::NameMatch),
        );
        let result = finish(scanner.found, Mode::Eradicate, false);
        assert_eq!(result.len(), 1);
        assert!(!result[0].preselected);
        assert!(result[0].shared_with.is_some());
    }

    #[test]
    fn refused_targets_never_reach_the_list() {
        let item = |path: PathBuf| Found {
            target: Target::Path { path, is_dir: true },
            category: Category::Files,
            confidence: Confidence::Certain,
            reason: Reason::InstallFolder,
            shared_with: None,
        };
        let found = vec![
            item(dirs().windows.clone()),
            item(dirs().program_files[0].clone()),
            item("D:\\Foo".into()),
            item("D:\\Foo\\Inner".into()),
        ];
        let result = finish(found, Mode::Eradicate, false);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].display, "D:\\Foo");
    }
}
