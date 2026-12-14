//! Known folders, path comparison and command-line parsing.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use windows::core::{GUID, PCWSTR};
use windows::Win32::Storage::FileSystem::{GetFileAttributesW, GetLongPathNameW};
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
use windows::Win32::UI::Shell::*;

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

pub fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

pub fn from_wide(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

fn known(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let raw = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const _));
        text.filter(|t| !t.is_empty()).map(PathBuf::from)
    }
}

/// Folders of this computer and of the current user.
#[derive(Debug)]
pub struct Dirs {
    pub windows: PathBuf,
    pub program_files: Vec<PathBuf>,
    pub common_files: Vec<PathBuf>,
    pub program_data: PathBuf,
    pub profile: PathBuf,
    pub roaming: PathBuf,
    pub local: PathBuf,
    pub local_low: PathBuf,
    pub temp: PathBuf,
    /// Desktop, Documents, Downloads and the like: the user's own files.
    pub user_content: Vec<PathBuf>,
    pub desktops: Vec<PathBuf>,
    /// The `Programs` folders of the Start menu.
    pub start_menus: Vec<PathBuf>,
    pub startups: Vec<PathBuf>,
}

pub fn dirs() -> &'static Dirs {
    static DIRS: OnceLock<Dirs> = OnceLock::new();
    DIRS.get_or_init(|| {
        let all = |ids: &[&GUID]| {
            let mut out: Vec<PathBuf> = Vec::new();
            for path in ids.iter().filter_map(|id| known(id)) {
                if !out.iter().any(|p| norm(p) == norm(&path)) {
                    out.push(path);
                }
            }
            out
        };
        let env = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let windows = known(&FOLDERID_Windows)
            .or_else(|| env("SystemRoot"))
            .unwrap_or_else(|| "C:\\Windows".into());
        let profile = known(&FOLDERID_Profile)
            .or_else(|| env("USERPROFILE"))
            .unwrap_or_else(|| "C:\\Users\\Default".into());
        let local = known(&FOLDERID_LocalAppData).unwrap_or_else(|| profile.join("AppData\\Local"));
        let mut program_files = all(&[&FOLDERID_ProgramFiles, &FOLDERID_ProgramFilesX86]);
        let mut common_files = all(&[
            &FOLDERID_ProgramFilesCommon,
            &FOLDERID_ProgramFilesCommonX86,
        ]);
        if let Some(native) = env("ProgramW6432") {
            if !program_files.iter().any(|p| norm(p) == norm(&native)) {
                common_files.push(native.join("Common Files"));
                program_files.push(native);
            }
        }
        Dirs {
            temp: local.join("Temp"),
            program_files,
            common_files,
            program_data: known(&FOLDERID_ProgramData).unwrap_or_else(|| "C:\\ProgramData".into()),
            roaming: known(&FOLDERID_RoamingAppData)
                .unwrap_or_else(|| profile.join("AppData\\Roaming")),
            local_low: known(&FOLDERID_LocalAppDataLow)
                .unwrap_or_else(|| profile.join("AppData\\LocalLow")),
            user_content: all(&[
                &FOLDERID_Desktop,
                &FOLDERID_Documents,
                &FOLDERID_Downloads,
                &FOLDERID_Pictures,
                &FOLDERID_Music,
                &FOLDERID_Videos,
                &FOLDERID_SavedGames,
                &FOLDERID_SkyDrive,
                &FOLDERID_Public,
                &FOLDERID_PublicDesktop,
                &FOLDERID_PublicDocuments,
            ]),
            desktops: all(&[&FOLDERID_Desktop, &FOLDERID_PublicDesktop]),
            start_menus: all(&[&FOLDERID_Programs, &FOLDERID_CommonPrograms]),
            startups: all(&[&FOLDERID_Startup, &FOLDERID_CommonStartup]),
            windows,
            profile,
            local,
        }
    })
}

/// Absolute path of a tool in System32, never looked up through `PATH`.
pub fn system32(tool: &str) -> PathBuf {
    dirs().windows.join("System32").join(tool)
}

/// Key for comparing paths: lower case, one kind of separator, no trailing one.
pub fn norm(path: impl AsRef<Path>) -> String {
    let text = path.as_ref().to_string_lossy().replace('/', "\\");
    let text = text
        .strip_prefix("\\\\?\\")
        .or_else(|| text.strip_prefix("\\??\\"))
        .unwrap_or(&text);
    let unc = text.starts_with("\\\\");
    let mut out = text
        .split('\\')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\\")
        .to_lowercase();
    if unc {
        out.insert_str(0, "\\\\");
    }
    out
}

/// Whether `child` is `parent` or lies inside it. Both must come from [`norm`].
pub fn within(child: &str, parent: &str) -> bool {
    !parent.is_empty()
        && child
            .strip_prefix(parent)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// Expands 8.3 names such as `PROGRA~1` when the path exists.
pub fn long_path(path: &Path) -> PathBuf {
    if !path.to_string_lossy().contains('~') {
        return path.to_path_buf();
    }
    let input = wide_path(path);
    let mut buffer = vec![0u16; 1024];
    unsafe {
        let len = GetLongPathNameW(PCWSTR(input.as_ptr()), Some(&mut buffer)) as usize;
        if len == 0 || len > buffer.len() {
            return path.to_path_buf();
        }
    }
    from_wide(&buffer).into()
}

pub fn expand_env(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let input = wide(text);
    let mut buffer = vec![0u16; 32768];
    let len = unsafe { ExpandEnvironmentStringsW(PCWSTR(input.as_ptr()), Some(&mut buffer)) };
    if len == 0 || len as usize > buffer.len() {
        return text.to_string();
    }
    from_wide(&buffer)
}

/// Junctions, symbolic links and cloud placeholders: never walked into.
pub fn is_reparse_point(path: &Path) -> bool {
    const REPARSE: u32 = 0x400;
    let path = wide_path(path);
    let attributes = unsafe { GetFileAttributesW(PCWSTR(path.as_ptr())) };
    attributes != u32::MAX && attributes & REPARSE != 0
}

/// Splits a command line into program and arguments. Uninstall strings often
/// leave out the quotes around a path with spaces.
pub fn split_command(command: &str) -> Option<(PathBuf, String)> {
    const RUNNABLE: [&str; 5] = [".exe", ".bat", ".cmd", ".com", ".msi"];
    let command = expand_env(command.trim());
    let command = command.trim();
    if command.is_empty() {
        return None;
    }
    if let Some(rest) = command.strip_prefix('"') {
        let end = rest.find('"')?;
        return Some((rest[..end].trim().into(), rest[end + 1..].trim().into()));
    }
    let lower = command.to_ascii_lowercase();
    let cuts: Vec<usize> = command
        .match_indices(' ')
        .map(|(i, _)| i)
        .chain(Some(command.len()))
        .filter(|&i| RUNNABLE.iter().any(|ext| lower[..i].ends_with(ext)))
        .collect();
    let cut = cuts
        .iter()
        .copied()
        .find(|&i| Path::new(&command[..i]).is_file())
        .or_else(|| cuts.first().copied())
        .unwrap_or_else(|| command.find(' ').unwrap_or(command.len()));
    Some((command[..cut].into(), command[cut..].trim().into()))
}

/// Splits `C:\x\app.exe,-3` into the file and the icon index.
pub fn split_icon(value: &str) -> (PathBuf, i32) {
    let value = expand_env(value.trim());
    let (file, index) = match value.rsplit_once(',') {
        Some((file, index)) if index.trim().parse::<i32>().is_ok() => {
            (file.to_string(), index.trim().parse().unwrap_or(0))
        }
        _ => (value, 0),
    };
    (file.trim().trim_matches('"').into(), index)
}

/// The first absolute local path mentioned in a command line or registry value,
/// in [`norm`] form. Good enough to tell whose file it is, not to run it.
pub fn mentioned_path(value: &str) -> Option<String> {
    let value = expand_env(value);
    let value = value.trim();
    let lower = value.to_lowercase();
    let value = if lower.starts_with("\\systemroot\\") {
        dirs()
            .windows
            .join(&value[12..])
            .to_string_lossy()
            .into_owned()
    } else if lower.starts_with("system32\\") || lower.starts_with("syswow64\\") {
        dirs().windows.join(value).to_string_lossy().into_owned()
    } else {
        value.trim_start_matches("\\??\\").to_string()
    };
    let bytes = value.as_bytes();
    let start = (0..bytes.len().saturating_sub(2)).find(|&i| {
        bytes[i].is_ascii_alphabetic()
            && bytes[i + 1] == b':'
            && matches!(bytes[i + 2], b'\\' | b'/')
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
    })?;
    let rest = &value[start..];
    let end = rest
        .find(['"', '|', '<', '>', '*', '?'])
        .unwrap_or(rest.len());
    let path = norm(&rest[..end]);
    (!path.is_empty()).then_some(path)
}

/// Size of a file or folder without following links.
pub fn size_of(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.is_file() {
        return meta.len();
    }
    if !meta.is_dir() || is_reparse_point(path) {
        return 0;
    }
    let mut total = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            // On Windows this metadata comes with the listing: no extra I/O.
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if !is_reparse_point(&entry.path()) {
                    stack.push(entry.path());
                }
            } else {
                total += meta.len();
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparison_respects_folder_boundaries() {
        assert!(within(&norm("C:\\Apps\\Foo\\a.exe"), &norm("c:/apps/foo/")));
        assert!(within(&norm("C:\\Apps\\Foo"), &norm("C:\\Apps\\Foo\\")));
        assert!(!within(&norm("C:\\Apps\\Foobar"), &norm("C:\\Apps\\Foo")));
        assert!(!within("c:\\x", ""));
    }

    #[test]
    fn splits_quoted_and_unquoted_commands() {
        let (exe, args) = split_command("\"C:\\A B\\un.exe\" /S /x").unwrap();
        assert_eq!(
            (exe.to_str().unwrap(), args.as_str()),
            ("C:\\A B\\un.exe", "/S /x")
        );
        let (exe, args) = split_command("C:\\No Such Dir\\un inst.exe /S").unwrap();
        assert_eq!(
            (exe.to_str().unwrap(), args.as_str()),
            ("C:\\No Such Dir\\un inst.exe", "/S")
        );
        let (exe, args) = split_command("MsiExec.exe /I{1234}").unwrap();
        assert_eq!(
            (exe.to_str().unwrap(), args.as_str()),
            ("MsiExec.exe", "/I{1234}")
        );
        assert!(split_command("   ").is_none());
    }

    #[test]
    fn icon_index_is_optional() {
        assert_eq!(
            split_icon("\"C:\\a\\b.exe\",-12"),
            ("C:\\a\\b.exe".into(), -12)
        );
        assert_eq!(split_icon("C:\\a, b\\c.ico"), ("C:\\a, b\\c.ico".into(), 0));
    }

    #[test]
    fn finds_paths_inside_values() {
        assert_eq!(
            mentioned_path("rundll32 \"C:\\App\\x.dll\",Run").as_deref(),
            Some("c:\\app\\x.dll")
        );
        assert_eq!(
            mentioned_path("\\??\\C:\\App\\drv.sys").as_deref(),
            Some("c:\\app\\drv.sys")
        );
        assert_eq!(mentioned_path("no path here"), None);
        assert_eq!(mentioned_path("Δοκιμή"), None);
    }
}
