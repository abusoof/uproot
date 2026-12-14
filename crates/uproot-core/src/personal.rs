//! Notices files that the user made, not the program: saved games, documents,
//! recordings, bookmarks. Programs like to keep them among their own files, where they
//! would be deleted together with the program.

use crate::paths::{dirs, is_reparse_point, norm, within};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Folder names, written without spaces and signs.
const FOLDERS: &[&str] = &[
    "htdocs",
    "minecraftworlds",
    "mydocuments",
    "myprojects",
    "recordings",
    "save",
    "savedata",
    "savedgames",
    "savefiles",
    "savegame",
    "savegames",
    "saves",
    "screenshots",
    "worlds",
];

/// File types that people make and programs hardly ever ship.
const TYPES: &[&str] = &[
    "accdb", "aep", "als", "blend", "cpr", "doc", "docx", "dwg", "flp", "kdbx", "kra", "mdb",
    "odp", "ods", "odt", "ppt", "pptx", "prproj", "psd", "pst", "sav", "skp", "veg", "xcf", "xls",
    "xlsx",
];

/// Bookmarks and history of browsers and mail programs, and wallets.
const FILES: &[&str] = &["bookmarks", "places.sqlite", "wallet.dat"];

/// Folders in which programs keep samples of such files. Updates renew them, so
/// their dates say nothing.
const SAMPLES: &[&str] = &["examples", "samples", "shellnew", "templates"];

/// Enough for real programs, and an end for absurd ones.
const MAX_ENTRIES: usize = 200_000;
const MAX_DEPTH: usize = 8;

/// The first thing inside the folder that looks like the user's own.
///
/// With `installed`, the program's files are still there. Then only what was
/// written after the installation counts, not the samples that came with it.
pub fn find(folder: &Path, installed: bool) -> Option<PathBuf> {
    search(folder, installed, 1).0.pop()
}

/// Everything inside that has to stay if the user's own files are to survive.
/// The folder itself, if it cannot be told apart from them.
pub fn find_all(folder: &Path, installed: bool) -> Vec<PathBuf> {
    const MANY: usize = 1000;
    let (found, complete) = search(folder, installed, MANY);
    if !found.is_empty() && (!complete || found.iter().any(|p| p == folder)) {
        return vec![folder.to_path_buf()];
    }
    found
}

/// At most `limit` finds, and whether every file was looked at.
fn search(folder: &Path, installed: bool, limit: usize) -> (Vec<PathBuf>, bool) {
    let mut found: Vec<PathBuf> = Vec::new();
    let since = installed
        .then(|| std::fs::metadata(folder).ok()?.created().ok())
        .flatten()
        .map(|created| created + Duration::from_secs(10 * 60));
    // Nobody saves documents below `Program Files`, where Windows does not even
    // allow it. Such files come from updates, for example those of Office.
    let key = norm(folder);
    let documents = !(installed && dirs().program_files.iter().any(|p| within(&key, &norm(p))));
    let mut left = MAX_ENTRIES;
    // The folder itself may be one, such as a `Saves` that an uninstaller left.
    if is_personal_folder(folder) && has_file(folder, since, &mut left, 0) {
        return (vec![folder.to_path_buf()], true);
    }
    let mut stack = vec![(folder.to_path_buf(), 0)];
    'folders: while let Some((dir, depth)) = stack.pop() {
        let mut inside = Vec::new();
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            if left == 0 || found.len() >= limit {
                return (found, false);
            }
            left -= 1;
            let Ok(meta) = entry.metadata() else { continue };
            let path = entry.path();
            if meta.is_dir() {
                if is_reparse_point(&path) {
                    continue;
                }
                if is_personal_folder(&path) && has_file(&path, since, &mut left, 0) {
                    found.push(path);
                    continue;
                }
                if depth < MAX_DEPTH && !(installed && is_named(&path, SAMPLES)) {
                    inside.push((path, depth + 1));
                }
            } else if documents && meta.len() > 0 && is_recent(&meta, since) {
                if is_profile_file(&path) {
                    // Bookmarks are worth little without the profile around them.
                    found.retain(|p| !p.starts_with(&dir));
                    found.push(dir);
                    continue 'folders;
                }
                if is_document(&path) {
                    found.push(path);
                }
            }
        }
        stack.append(&mut inside);
    }
    (found, true)
}

fn is_personal_folder(path: &Path) -> bool {
    is_named(path, FOLDERS)
}

fn is_named(path: &Path, names: &[&str]) -> bool {
    let name: String = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    names.contains(&name.as_str())
}

fn is_profile_file(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    FILES.contains(&name.to_lowercase().as_str())
}

fn is_document(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| TYPES.contains(&e.to_string_lossy().to_lowercase().as_str()))
}

/// Installers keep the old date of the files they unpack, so a file that is
/// older than its arrival on this disk came with the program.
fn is_recent(meta: &Metadata, since: Option<SystemTime>) -> bool {
    let Some(since) = since else { return true };
    let (Ok(created), Ok(modified)) = (meta.created(), meta.modified()) else {
        return true;
    };
    modified + Duration::from_secs(2) >= created && modified > since
}

fn has_file(folder: &Path, since: Option<SystemTime>, left: &mut usize, depth: usize) -> bool {
    for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        if *left == 0 {
            return false;
        }
        *left -= 1;
        let Ok(meta) = entry.metadata() else { continue };
        let hit = if meta.is_dir() {
            depth < 4
                && !is_reparse_point(&entry.path())
                && has_file(&entry.path(), since, left, depth + 1)
        } else {
            meta.len() > 0 && is_recent(&meta, since)
        };
        if hit {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let path = crate::paths::dirs()
                .temp
                .join(format!("uproot-personal-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        /// Writes a file whose last change lies `minutes` from now.
        fn file(&self, name: &str, minutes: i64) -> PathBuf {
            let path = self.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "x").unwrap();
            let shift = Duration::from_secs(minutes.unsigned_abs() * 60);
            let now = SystemTime::now();
            let time = if minutes < 0 {
                now - shift
            } else {
                now + shift
            };
            let file = fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(time).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn finds_saves_and_documents() {
        let f = Folder::new("a");
        f.file("bin\\program.dll", 0);
        f.file("readme.txt", 0);
        fs::create_dir_all(f.0.join("Saves")).unwrap();
        assert_eq!(find(&f.0, false), None, "an empty folder is no loss");
        f.file("data\\Saved Games\\slot1\\a.bin", 0);
        assert_eq!(find(&f.0, false), Some(f.0.join("data\\Saved Games")));

        let g = Folder::new("b");
        let thesis = g.file("work\\Thesis.DOCX", 0);
        assert_eq!(find(&g.0, false), Some(thesis));

        let h = Folder::new("d");
        h.file("User Data\\Default\\Bookmarks", 0);
        h.file("User Data\\Default\\Saves\\x", 0);
        let notes = h.file("User Data\\notes.docx", 0);
        let mut all = find_all(&h.0, false);
        all.sort();
        assert_eq!(all, [h.0.join("User Data\\Default"), notes]);

        // Nothing can go without the user's files: the whole folder is theirs.
        h.file("places.sqlite", 0);
        assert_eq!(find_all(&h.0, false), std::slice::from_ref(&h.0));
    }

    #[test]
    fn files_that_came_with_the_program_do_not_count() {
        let f = Folder::new("c");
        // Unpacked with its old date, and written during the installation.
        f.file("samples\\sample.xlsx", -60 * 24 * 300);
        f.file("screenshots\\intro.png", -60 * 24 * 300);
        f.file("data\\template.docx", 1);
        f.file("root\\ShellNew\\new.xlsx", 60);
        assert_eq!(find(&f.0, true), None);
        assert!(find(&f.0, false).is_some());
        // Saved later, by the user.
        let mine = f.file("data\\mine.xlsx", 60);
        assert_eq!(find(&f.0, true), Some(mine));
    }
}
