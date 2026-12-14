//! Finds installed programs: registered, Store, hidden and unregistered ones.

use crate::appx;
use crate::model::*;
use crate::names::{self, normalize};
use crate::paths::{dirs, long_path, norm, split_command, split_icon, system32, within};
use crate::registry::{self, is_guid, text, UNINSTALL, UNINSTALL_32};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use winreg::enums::{KEY_READ, KEY_WOW64_64KEY};
use winreg::RegKey;

/// Every program on this computer that the current user can see.
pub fn list() -> Vec<Program> {
    let store = std::thread::spawn(|| appx::list().unwrap_or_default());
    let mut programs = registered();
    programs.extend(unregistered(&programs));
    programs.extend(store.join().unwrap_or_default());
    programs.sort_by_cached_key(|p| p.name.to_lowercase());
    programs
}

fn registered() -> Vec<Program> {
    let mut out = Vec::new();
    for (tag, hive, path) in [
        ("hklm", Hive::Hklm, UNINSTALL),
        ("hklm32", Hive::Hklm, UNINSTALL_32),
        ("hkcu", Hive::Hkcu, UNINSTALL),
        ("hkcu32", Hive::Hkcu, UNINSTALL_32),
    ] {
        let location = RegLocation::new(hive, path);
        let Ok(root) = registry::open(&location) else {
            continue;
        };
        for name in root.enum_keys().flatten() {
            let Ok(key) = root.open_subkey_with_flags(&name, KEY_READ | KEY_WOW64_64KEY) else {
                continue;
            };
            if let Some(program) = read_entry(&key, &name, tag, location.child(&name)) {
                out.push(program);
            }
        }
    }
    locate_msi(&mut out);
    out
}

/// Many `.msi` packages, 7-Zip for one, do not say where they were installed.
/// Windows Installer knows it from their files.
fn locate_msi(programs: &mut [Program]) {
    let missing = |p: &Program| p.install_location.is_none() && p.product_code.is_some();
    let products: Vec<String> = programs
        .iter()
        .filter(|p| missing(p))
        .filter_map(|p| p.product_code.clone())
        .collect();
    if products.is_empty() {
        return;
    }
    let files = registry::msi_files(&products);
    for program in programs.iter_mut().filter(|p| missing(p)) {
        let files = program.product_code.as_ref().and_then(|c| files.get(c));
        program.install_location = files
            .and_then(|files| common_folder(files))
            .and_then(|folder| named_folder(&folder, &program.name));
    }
}

/// The innermost folder that holds the files in one of the program folders.
/// Others, such as shortcuts and shared libraries, do not count, and a package
/// with files in several places is at home where most of them are.
fn common_folder(files: &[String]) -> Option<PathBuf> {
    let d = dirs();
    let mut roots: Vec<String> = d.program_files.iter().map(norm).collect();
    roots.push(norm(&d.local));
    let shared: Vec<String> = d.common_files.iter().map(norm).collect();
    // By the folder directly below `Program Files`.
    let mut groups: HashMap<String, (usize, PathBuf)> = HashMap::new();
    for file in files {
        let path = long_path(Path::new(file));
        // A component may also be a whole folder, written with a final `\`.
        let folder = if file.ends_with('\\') {
            Some(path.as_path())
        } else {
            path.parent()
        };
        let Some(folder) = folder else { continue };
        let key = norm(folder);
        let below = roots
            .iter()
            .find_map(|r| key.strip_prefix(&format!("{r}\\")));
        let Some(top) = below.and_then(|rest| rest.split('\\').next()) else {
            continue;
        };
        if shared.iter().any(|s| within(&key, s)) {
            continue;
        }
        let group = key[..key.len() - below.unwrap_or_default().len() + top.len()].to_string();
        let (count, common) = groups.entry(group).or_insert((0, folder.to_path_buf()));
        *count += 1;
        if let Some(both) = common.ancestors().find(|a| within(&key, &norm(a))) {
            *common = both.to_path_buf();
        }
    }
    groups.into_values().max_by_key(|g| g.0).map(|g| g.1)
}

fn read_entry(key: &RegKey, key_name: &str, tag: &str, reg: RegLocation) -> Option<Program> {
    let name = text(key, "DisplayName");
    let uninstall_string = text(key, "UninstallString");
    let install_text = text(key, "InstallLocation");
    if name.is_empty() && uninstall_string.is_empty() && install_text.is_empty() {
        // Leftover of an entry, with nothing that tells what it was.
        return None;
    }
    let flag = |value: &str| key.get_value::<u32, _>(value).unwrap_or(0) == 1;
    let is_msi = flag("WindowsInstaller") || uninstall_string.to_lowercase().contains("msiexec");
    let product_code = is_guid(key_name)
        .then(|| key_name.to_string())
        .filter(|_| is_msi);

    let hidden = if flag("SystemComponent") {
        Some(HiddenReason::SystemComponent)
    } else if !text(key, "ParentKeyName").is_empty() || !text(key, "ParentDisplayName").is_empty() {
        Some(HiddenReason::ChildComponent)
    } else if name.is_empty() || uninstall_string.is_empty() {
        Some(HiddenReason::NoUninstaller)
    } else {
        None
    };
    let broken = !is_msi && !uninstall_string.is_empty() && uninstaller_missing(&uninstall_string);
    let size_kb = key.get_value::<u32, _>("EstimatedSize").unwrap_or(0);
    let publisher = text(key, "Publisher");
    let display_icon = text(key, "DisplayIcon");
    let install_location = clean_folder(&install_text)
        .or_else(|| derived_folder(&display_icon, &name))
        .or_else(|| derived_folder(&uninstall_string, &name));
    let name = if name.is_empty() {
        key_name.to_string()
    } else {
        name
    };
    Some(Program {
        id: format!("{tag}:{key_name}"),
        guard: match guard_for(&name, &publisher) {
            // Parts of something else: its main entry is the right one to remove.
            Guard::None
                if matches!(
                    hidden,
                    Some(HiddenReason::SystemComponent | HiddenReason::ChildComponent)
                ) =>
            {
                Guard::Caution
            }
            guard => guard,
        },
        role: role_for(&name, &publisher),
        publisher,
        version: text(key, "DisplayVersion"),
        install_date: install_date(key),
        size_bytes: (size_kb > 0).then(|| u64::from(size_kb) * 1024),
        kind: ProgramKind::Desktop,
        hidden,
        broken,
        install_location,
        uninstall_string,
        quiet_uninstall_string: text(key, "QuietUninstallString"),
        product_code,
        reg: Some(reg),
        display_icon,
        package_full_name: None,
        package_family: None,
        name,
    })
}

fn clean_folder(value: &str) -> Option<PathBuf> {
    let value = crate::paths::expand_env(value.trim().trim_matches('"').trim());
    if value.is_empty() {
        return None;
    }
    let path = long_path(Path::new(value.trim_end_matches(['\\', '/'])));
    path.is_absolute().then_some(path)
}

/// Guesses the program folder from its icon or uninstaller. Only a folder whose
/// name resembles the program counts: a Steam game is uninstalled by Steam, and
/// that must not make Steam's folder the game's.
fn derived_folder(command: &str, name: &str) -> Option<PathBuf> {
    let (file, _) = split_icon(command);
    let file = if file.is_file() {
        file
    } else {
        split_command(command)?.0
    };
    named_folder(&long_path(file.parent()?), name)
}

/// The folder, or one around it, that has the name of the program.
fn named_folder(start: &Path, name: &str) -> Option<PathBuf> {
    let key = normalize(name);
    if key.chars().count() < 3 {
        return None;
    }
    let mut folder = start.to_path_buf();
    for _ in 0..3 {
        if !folder.is_absolute() || crate::safety::check_path(&folder).is_err() {
            return None;
        }
        let part = normalize(&folder.file_name()?.to_string_lossy());
        if part.chars().count() >= 3
            && !names::is_generic(&part)
            && (key.contains(&part) || part.contains(&key))
        {
            return Some(folder);
        }
        folder = folder.parent()?.to_path_buf();
    }
    None
}

fn uninstaller_missing(command: &str) -> bool {
    let Some((exe, _)) = split_command(command) else {
        return true;
    };
    if exe.is_absolute() {
        return !exe.exists();
    }
    // `rundll32.exe ...` and the like come from System32.
    !system32(&exe.to_string_lossy()).exists()
        && !system32(&format!("{}.exe", exe.display())).exists()
        && !dirs().windows.join(&exe).exists()
}

fn install_date(key: &RegKey) -> String {
    let raw = text(key, "InstallDate");
    if raw.len() == 8 && raw.chars().all(|c| c.is_ascii_digit()) {
        let (month, day) = (&raw[4..6], &raw[6..8]);
        if ("01"..="12").contains(&month) && ("01"..="31").contains(&day) {
            return format!("{}-{month}-{day}", &raw[..4]);
        }
    }
    // Otherwise the last change of the entry, as Windows Settings does.
    key.query_info()
        .ok()
        .map(|info| {
            let t = info.get_last_write_time_system();
            format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
        })
        .unwrap_or_default()
}

fn guard_for(name: &str, publisher: &str) -> Guard {
    let name = name.to_lowercase();
    let publisher = publisher.to_lowercase();
    if name.contains("webview2") {
        // Uproot and many other programs draw their windows with it.
        return Guard::Blocked;
    }
    let part_of_windows = publisher.contains("microsoft")
        && ["edge", "windows software development kit", "update health"]
            .iter()
            .any(|part| name.contains(part));
    if part_of_windows || role_for(&name, &publisher).is_some() {
        Guard::Caution
    } else {
        Guard::None
    }
}

fn role_for(name: &str, publisher: &str) -> Option<Role> {
    let name = name.to_lowercase();
    let publisher = publisher.to_lowercase();
    let has = |parts: &[&str]| parts.iter().any(|part| name.contains(part));
    if publisher.contains("microsoft")
        && has(&[
            "visual c++",
            ".net",
            "windows app runtime",
            "windows desktop runtime",
            "directx",
        ])
    {
        return Some(Role::Runtime);
    }
    let driver = has(&["driver", "chipset", "firmware"])
        || (publisher.contains("nvidia") && name.contains("graphics"));
    driver.then_some(Role::Driver)
}

/// Folders of Windows and of the makers of the hardware, as [`normalize`] has them.
const NOT_PROGRAMS: &[&str] = &[
    "amd",
    "commonfiles",
    "dotnet",
    "installshieldinstallationinformation",
    "intel",
    "microsoft",
    "modifiablewindowsapps",
    "msbuild",
    "nvidia",
    "nvidiacorporation",
    "packagecache",
    "realtek",
    "referenceassemblies",
    "uninstallinformation",
    "uproot",
    "windowsapps",
];

pub(crate) fn is_never_a_program(key: &str) -> bool {
    NOT_PROGRAMS.contains(&key) || key.starts_with("windows") || key.starts_with("microsoft")
}

/// Folders in the usual places that hold a program nobody registered.
fn unregistered(known: &[Program]) -> Vec<Program> {
    let folders: Vec<String> = known
        .iter()
        .filter_map(|p| p.install_location.as_deref().map(norm))
        .collect();
    // Programs that run from a folder but do not name it as their location.
    let files: Vec<String> = known
        .iter()
        .flat_map(|p| {
            [
                Some(split_icon(&p.display_icon).0),
                split_command(&p.uninstall_string).map(|c| c.0),
            ]
        })
        .flatten()
        .map(norm)
        .collect();
    let mut names: HashSet<String> = HashSet::new();
    for p in known {
        names.extend(names::product_aliases(&p.name, &p.publisher));
        names.extend(names::publisher_folder_names(&p.publisher));
    }

    let mut roots = dirs().program_files.clone();
    roots.push(dirs().local.join("Programs"));
    let mut out = Vec::new();
    for root in roots {
        for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
            let path = entry.path();
            if !entry.file_type().is_ok_and(|t| t.is_dir())
                || crate::safety::check_path(&path).is_err()
            {
                continue;
            }
            let title = entry.file_name().to_string_lossy().into_owned();
            let name = normalize(&title);
            if is_never_a_program(&name) || names.contains(&name) {
                continue;
            }
            let key = norm(&path);
            let claimed = folders.iter().any(|f| within(f, &key) || within(&key, f))
                || files.iter().any(|f| within(f, &key));
            if claimed {
                continue;
            }
            let Some(exe) = main_executable(&path, &name) else {
                continue;
            };
            out.push(Program {
                id: format!("dir:{key}"),
                name: title,
                publisher: String::new(),
                version: String::new(),
                install_date: String::new(),
                size_bytes: None,
                kind: ProgramKind::Unregistered,
                hidden: Some(HiddenReason::NotRegistered),
                guard: Guard::Caution,
                role: None,
                broken: false,
                install_location: Some(path),
                uninstall_string: String::new(),
                quiet_uninstall_string: String::new(),
                product_code: None,
                reg: None,
                display_icon: exe.to_string_lossy().into_owned(),
                package_full_name: None,
                package_family: None,
            });
        }
    }
    out
}

/// The largest program in the first levels, preferring one named like the folder.
fn main_executable(folder: &Path, name: &str) -> Option<PathBuf> {
    executables(folder, 2, 200).into_iter().max_by_key(|exe| {
        let stem = normalize(&exe.file_stem().unwrap_or_default().to_string_lossy());
        let size = std::fs::metadata(exe).map(|m| m.len()).unwrap_or(0);
        (stem == name, size)
    })
}

/// `.exe` files down to a depth, at most `limit` of them.
pub fn executables(folder: &Path, depth: usize, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(folder.to_path_buf(), 0)];
    while let Some((dir, level)) = stack.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            if out.len() >= limit {
                return out;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                if level < depth && !crate::paths::is_reparse_point(&path) {
                    stack.push((path, level + 1));
                }
            } else if path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
            {
                out.push(path);
            }
        }
    }
    out
}

/// The picture shown for a program, as PNG.
pub fn icon(program: &Program) -> Option<Vec<u8>> {
    if program.kind == ProgramKind::Store {
        return std::fs::read(appx::logo_file(&program.display_icon)?).ok();
    }
    let (file, index) = split_icon(&program.display_icon);
    if file.is_absolute() {
        if let Ok(png) = crate::shell::icon_png(&file, index, 48) {
            return Some(png);
        }
    }
    if let Some(folder) = &program.install_location {
        if let Some(exe) = main_executable(folder, &normalize(&program.name)) {
            if let Ok(png) = crate::shell::icon_png(&exe, 0, 48) {
                return Some(png);
            }
        }
    }
    let (exe, _) = split_command(&program.uninstall_string)?;
    if !exe.is_absolute() || within(&norm(&exe), &norm(&dirs().windows)) {
        return None;
    }
    crate::shell::icon_png(&exe, 0, 48).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_msi_program_is_located_by_its_files() {
        let root = dirs().program_files[0].to_string_lossy().into_owned();
        let file = |rest: &str| format!("{root}\\{rest}");
        let files = [
            file("7-Zip\\7z.exe"),
            file("7-Zip\\Lang\\ar.txt"),
            file("Common Files\\Shared\\x.dll"),
            "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs\\7-Zip\\x.lnk".into(),
        ];
        let folder = common_folder(&files).unwrap();
        assert_eq!(folder, PathBuf::from(file("7-Zip")));
        assert_eq!(
            named_folder(&folder, "7-Zip 26.06 (x64 edition)"),
            Some(folder)
        );

        // Zoom: one component names an empty folder next to the real one.
        let files = [
            file("Zoom Communications\\"),
            file("Zoom\\bin\\a.dll"),
            file("Zoom\\bin\\pcm\\b.pcm"),
        ];
        let folder = common_folder(&files).unwrap();
        assert_eq!(
            named_folder(&folder, "Zoom Workplace (64-bit)"),
            Some(PathBuf::from(file("Zoom")))
        );

        // A plug-in must not claim the folder of the program it extends.
        let files = [
            file("Photo Tool\\a.dll"),
            file("Photo Tool\\plugins\\b.dll"),
        ];
        let folder = common_folder(&files).unwrap();
        assert_eq!(named_folder(&folder, "Magic Filter"), None);
    }
}
