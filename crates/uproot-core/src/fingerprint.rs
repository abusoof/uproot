//! Everything that identifies a program, recorded before it is uninstalled.

use crate::inventory::executables;
use crate::model::*;
use crate::names::{self, normalize, push_alias};
use crate::paths::{norm, split_command, split_icon, within};
use crate::registry;
use std::path::{Path, PathBuf};

/// Another installed program, whose files must not be mistaken for leftovers.
#[derive(Clone, Debug)]
pub struct Neighbour {
    pub name: String,
    pub aliases: Vec<String>,
    pub publishers: Vec<String>,
    pub folder: Option<String>,
    reg: Option<RegLocation>,
}

impl Neighbour {
    /// Some programs take their helpers along when they go, as Firefox does
    /// with its maintenance service.
    pub fn is_gone(&self) -> bool {
        self.reg.as_ref().is_some_and(|r| !registry::exists(r))
    }
}

#[derive(Clone, Debug)]
pub struct Fingerprint {
    pub program: Program,
    /// Product names: a folder called exactly this is most likely the program's.
    pub aliases: Vec<String>,
    /// Weaker hints: the uninstall key and the name of the main executable.
    pub hints: Vec<String>,
    pub publishers: Vec<String>,
    pub folders: Vec<PathBuf>,
    /// Lower-case file names of the program's executables.
    pub executables: Vec<String>,
    pub executable_paths: Vec<PathBuf>,
    pub neighbours: Vec<Neighbour>,
    /// Another version of the same product stays installed.
    pub twin: Option<String>,
    /// Uninstalled long ago: nothing is known but the name the user gave.
    pub by_name: bool,
    /// What opened with the program. Afterwards nothing tells any more whose the
    /// remains of these entries were.
    pub registered: Registered,
}

/// File types, links and components that a program has registered.
#[derive(Clone, Debug, Default)]
pub struct Registered {
    /// Keys such as VLC.mp4, steam or a COM class.
    pub classes: Vec<RegLocation>,
    /// Keys such as .mp4 that mention one of them.
    pub extensions: Vec<RegLocation>,
}

/// Helpers that many programs ship under the same name.
const COMMON_EXECUTABLES: &[&str] = &[
    "7z.exe",
    "7za.exe",
    "adb.exe",
    "cefsharp.browsersubprocess.exe",
    "crashpad_handler.exe",
    "createdump.exe",
    "curl.exe",
    "dotnet.exe",
    "elevate.exe",
    "elevation_service.exe",
    "ffmpeg.exe",
    "ffprobe.exe",
    "git.exe",
    "installer.exe",
    "java.exe",
    "javaw.exe",
    "launcher.exe",
    "node.exe",
    "notification_helper.exe",
    "openssl.exe",
    "python.exe",
    "pythonw.exe",
    "qtwebengineprocess.exe",
    "setup.exe",
    "squirrel.exe",
    "unins000.exe",
    "uninst.exe",
    "uninstall.exe",
    "uninstaller.exe",
    "unitycrashhandler32.exe",
    "unitycrashhandler64.exe",
    "update.exe",
    "updater.exe",
    "vc_redist.x64.exe",
    "vc_redist.x86.exe",
];

impl Fingerprint {
    pub fn capture(program: &Program, all: &[Program]) -> Self {
        let mut aliases = names::product_aliases(&program.name, &program.publisher);
        let mut hints = Vec::new();
        let mut folders = Vec::new();
        if let Some(folder) = &program.install_location {
            // Refused locations, such as `C:\Windows`, identify nothing.
            if crate::safety::check_path(folder).is_ok() {
                if let Some(name) = folder.file_name() {
                    // Also without the publisher: Microsoft VS Code.
                    for alias in names::product_aliases(&name.to_string_lossy(), &program.publisher)
                    {
                        push_alias(&mut aliases, alias);
                    }
                }
                folders.push(folder.clone());
            }
        }
        if let Some((_, key)) = program.id.split_once(':') {
            if program.kind == ProgramKind::Desktop && !registry::is_guid(key) {
                push_alias(&mut hints, normalize(key.trim_end_matches("_is1")));
            }
        }
        let icon = split_icon(&program.display_icon).0;
        let icon_is_own = folders.iter().any(|f| within(&norm(&icon), &norm(f)));
        if icon_is_own
            && icon
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            if let Some(stem) = icon.file_stem() {
                push_alias(&mut hints, normalize(&stem.to_string_lossy()));
            }
        }
        hints.retain(|h| !aliases.contains(h));

        let executable_paths: Vec<PathBuf> = folders
            .iter()
            .flat_map(|f| executables(f, 4, 400))
            .collect();
        let mut executables: Vec<String> = executable_paths
            .iter()
            .filter_map(|e| e.file_name())
            .map(|n| n.to_string_lossy().to_lowercase())
            .filter(|n| !COMMON_EXECUTABLES.contains(&n.as_str()))
            .collect();
        executables.sort();
        executables.dedup();

        let mut twin = None;
        let mut neighbours = Vec::new();
        for other in all.iter().filter(|o| o.id != program.id) {
            match relation(program, other) {
                Relation::SameProgram => continue,
                Relation::OtherVersion => twin = Some(other.name.clone()),
                Relation::Different => {}
            }
            let mut aliases = names::product_aliases(&other.name, &other.publisher);
            if let Some(name) = other.install_location.as_deref().and_then(Path::file_name) {
                push_alias(&mut aliases, normalize(&name.to_string_lossy()));
            }
            neighbours.push(Neighbour {
                name: other.name.clone(),
                aliases,
                publishers: names::publisher_aliases(&other.publisher),
                folder: other.install_location.as_deref().map(norm),
                reg: other.reg.clone(),
            });
        }

        let mut print = Self {
            publishers: names::publisher_aliases(&program.publisher),
            program: program.clone(),
            aliases,
            hints,
            folders,
            executables,
            executable_paths,
            neighbours,
            twin,
            by_name: false,
            registered: Registered::default(),
        };
        print.registered = crate::scan::registered(&print);
        print
    }

    /// For a program that is no longer installed, of which only the name is
    /// known. `None` if the name says too little or belongs to something that
    /// is still there.
    pub fn of_removed(name: &str, all: &[Program]) -> Option<Self> {
        let name = name.trim().trim_end_matches('.');
        if name.len() > 100 || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|', '%']) {
            return None;
        }
        let key = normalize(name);
        if crate::inventory::is_never_a_program(&key) {
            return None;
        }
        let program = Program {
            id: format!("gone:{key}"),
            name: name.to_string(),
            publisher: String::new(),
            version: String::new(),
            install_date: String::new(),
            size_bytes: None,
            kind: ProgramKind::Unregistered,
            hidden: None,
            guard: Guard::None,
            role: None,
            broken: false,
            install_location: None,
            uninstall_string: String::new(),
            quiet_uninstall_string: String::new(),
            product_code: None,
            reg: None,
            display_icon: String::new(),
            package_full_name: None,
            package_family: None,
        };
        let mut print = Self::capture(&program, all);
        // Too short or too common to search for.
        let alias = print.aliases.first()?.clone();
        let taken = print.twin.is_some()
            || print.neighbours.iter().any(|n| n.aliases.contains(&alias))
            || all
                .iter()
                .any(|p| names::publisher_folder_names(&p.publisher).contains(&alias));
        if taken {
            return None;
        }
        // Where it probably was. What points to a folder that no longer exists is
        // dead in any case.
        let d = crate::paths::dirs();
        print.folders = d
            .program_files
            .iter()
            .cloned()
            .chain([d.local.join("Programs"), d.local.clone(), d.roaming.clone()])
            .map(|root| root.join(name))
            .filter(|f| crate::safety::check_path(f).is_ok() && !f.exists())
            .collect();
        print.executables = vec![format!("{alias}.exe")];
        print.by_name = true;
        Some(print)
    }

    /// The program's own folders, in [`norm`] form.
    pub fn folder_keys(&self) -> Vec<String> {
        self.folders.iter().map(norm).collect()
    }

    /// Whether the program is still on this computer. Some uninstallers forget
    /// their own entry, so an entry without any program file does not count.
    pub fn still_installed(&self) -> bool {
        if let Some(name) = &self.program.package_full_name {
            return crate::appx::is_installed(name);
        }
        let files_left = self.executable_paths.iter().any(|e| {
            let name = e
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase();
            !name.contains("unins") && e.exists()
        });
        match &self.program.reg {
            None => files_left,
            Some(reg) if !registry::exists(reg) => false,
            Some(_) if !self.executable_paths.is_empty() => files_left,
            Some(_) if self.program.product_code.is_some() => true,
            Some(_) => split_command(&self.program.uninstall_string)
                .is_some_and(|(exe, _)| exe.is_absolute() && exe.exists()),
        }
    }
}

#[derive(PartialEq, Eq, Debug)]
enum Relation {
    /// A second entry of the same installation.
    SameProgram,
    OtherVersion,
    Different,
}

fn relation(a: &Program, b: &Program) -> Relation {
    let (name_a, name_b) = (normalize(&a.name), normalize(&b.name));
    let folder = |p: &Program| p.install_location.as_deref().map(norm);
    let same_folder = folder(a).is_some() && folder(a) == folder(b);
    if name_a != name_b {
        // "Foo" and its hidden "Foo Core" in one folder belong together.
        let related = name_a.starts_with(&name_b) || name_b.starts_with(&name_a);
        return if same_folder && related {
            Relation::SameProgram
        } else {
            Relation::Different
        };
    }
    let conflict = folder(a).is_some() && folder(b).is_some() && !same_folder;
    if same_folder || (!conflict && a.version == b.version) {
        Relation::SameProgram
    } else {
        Relation::OtherVersion
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn program(id: &str, name: &str, publisher: &str, folder: Option<&str>) -> Program {
        Program {
            id: id.into(),
            name: name.into(),
            publisher: publisher.into(),
            version: "1.0".into(),
            install_date: String::new(),
            size_bytes: None,
            kind: ProgramKind::Desktop,
            hidden: None,
            guard: Guard::None,
            role: None,
            broken: false,
            install_location: folder.map(PathBuf::from),
            uninstall_string: String::new(),
            quiet_uninstall_string: String::new(),
            product_code: None,
            reg: None,
            display_icon: String::new(),
            package_full_name: None,
            package_family: None,
        }
    }

    #[test]
    fn recognises_second_entries_and_other_versions() {
        let a = program("1", "Foo 1.0", "Acme", Some("D:\\Foo1"));
        let same = program("2", "Foo Core", "Acme", Some("D:\\Foo1"));
        let newer = program("3", "Foo 2.0", "Acme", Some("D:\\Foo2"));
        let guest = program("4", "Bar", "Acme", Some("D:\\Foo1"));
        assert_eq!(relation(&a, &same), Relation::SameProgram);
        assert_eq!(relation(&a, &newer), Relation::OtherVersion);
        assert_eq!(relation(&a, &guest), Relation::Different);

        let print = Fingerprint::capture(&a, &[a.clone(), same, newer, guest]);
        assert_eq!(print.twin.as_deref(), Some("Foo 2.0"));
        assert_eq!(print.neighbours.len(), 2);
    }

    #[test]
    fn only_a_telling_name_is_searched_for() {
        let mut installed = program("1", "Foo Player", "Acme Inc.", Some("D:\\FooPlayer"));
        let all = [installed.clone()];
        let found = |name: &str| Fingerprint::of_removed(name, &all).is_some();
        assert!(found("Rocket"));
        for name in [
            "",
            "ab",
            "player",
            "Windows",
            "Microsoft",
            "NVIDIA",
            "..\\..\\Windows",
            "C:\\Foo",
            "*",
            // Still installed, and the maker of something installed.
            "foo-player",
            "Acme",
        ] {
            assert!(!found(name), "{name}");
        }
        installed.name = "Rocket 2".into();
        assert!(Fingerprint::of_removed("Rocket", &[installed]).is_none());

        let print = Fingerprint::of_removed("Rocket", &all).unwrap();
        assert!(!print.still_installed());
        assert!(print.folders.iter().all(|f| f.ends_with("Rocket")));
    }

    #[test]
    fn a_protected_install_location_is_ignored() {
        let windows = crate::paths::dirs().windows.to_string_lossy().into_owned();
        for folder in ["C:\\", windows.as_str()] {
            let p = program("1", "Evil", "", Some(folder));
            let print = Fingerprint::capture(&p, &[]);
            assert!(print.folders.is_empty());
            assert!(print.executable_paths.is_empty());
        }
    }
}
