//! The last line of defence: decides what may never be deleted.
//!
//! The scanner can be wrong, an uninstall entry can be malicious
//! (`InstallLocation=C:\Windows`), and a folder can be a link to somewhere else.
//! Nothing is removed unless it passes these checks.

use crate::model::{Hive, RegLocation};
use crate::paths::{dirs, norm, within};
use crate::registry;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not an absolute path on a local drive.
    NotLocal,
    /// A folder that Windows or the user profile is built from.
    Essential,
    /// Inside a folder that belongs to Windows.
    WindowsOwned,
    /// Uproot itself, or its backups.
    Uproot,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Refusal::NotLocal => "not a path on a local drive",
            Refusal::Essential => "this location is essential to Windows or your profile",
            Refusal::WindowsOwned => "this location belongs to Windows",
            Refusal::Uproot => "this location belongs to Uproot",
        })
    }
}

impl std::error::Error for Refusal {}

struct Rules {
    /// These, and every folder above them, must stay.
    anchors: Vec<String>,
    /// Nothing inside these may go...
    owned: Vec<String>,
    /// ...except strict children of these.
    exceptions: Vec<String>,
    own: Vec<String>,
}

fn rules() -> &'static Rules {
    static RULES: OnceLock<Rules> = OnceLock::new();
    RULES.get_or_init(|| {
        let d = dirs();
        let mut anchors: Vec<PathBuf> = vec![
            d.windows.clone(),
            d.windows.join("System32"),
            d.program_data.clone(),
            d.profile.clone(),
            d.roaming.clone(),
            d.local.clone(),
            d.local_low.clone(),
            d.temp.clone(),
            d.local.join("Programs"),
            d.local.join("Packages"),
            d.local.join("VirtualStore"),
            d.local.join("CrashDumps"),
            d.windows.join("Temp"),
            d.windows.join("Prefetch"),
        ];
        anchors.extend(d.program_files.iter().cloned());
        anchors.extend(d.common_files.iter().cloned());
        anchors.extend(d.user_content.iter().cloned());
        anchors.extend(d.desktops.iter().cloned());
        anchors.extend(d.start_menus.iter().cloned());
        anchors.extend(d.startups.iter().cloned());

        let pinned = d
            .roaming
            .join("Microsoft\\Internet Explorer\\Quick Launch\\User Pinned\\TaskBar");
        anchors.push(pinned.clone());

        let mut owned = vec![
            d.windows.clone(),
            d.program_data.join("Microsoft"),
            d.program_data.join("Packages"),
            d.program_data.join("Package Cache"),
            d.roaming.join("Microsoft"),
            d.local.join("Microsoft"),
            d.local_low.join("Microsoft"),
        ];
        for pf in &d.program_files {
            for name in [
                "WindowsApps",
                "ModifiableWindowsApps",
                "Internet Explorer",
                "Windows Defender",
                "Windows Defender Advanced Threat Protection",
                "Windows Mail",
                "Windows Media Player",
                "Windows NT",
                "Windows Photo Viewer",
                "Windows Security",
                "Windows Sidebar",
                "WindowsPowerShell",
                "Microsoft\\EdgeWebView",
                "Microsoft\\EdgeUpdate",
                "Microsoft\\EdgeCore",
            ] {
                owned.push(pf.join(name));
            }
        }
        for cf in &d.common_files {
            for name in ["microsoft shared", "System", "Services"] {
                owned.push(cf.join(name));
            }
        }

        let mut exceptions = vec![d.windows.join("Temp"), d.windows.join("Prefetch"), pinned];
        exceptions.extend(d.start_menus.iter().cloned());

        let mut own = vec![crate::backup::data_root()];
        // A development build lives in `target`; the folder of a released one is its own.
        if let Ok(exe) = std::env::current_exe() {
            own.push(exe);
        }

        let keys = |v: Vec<PathBuf>| v.iter().map(norm).collect();
        Rules {
            anchors: keys(anchors),
            owned: keys(owned),
            exceptions: keys(exceptions),
            own: keys(own),
        }
    })
}

/// Names that exist at the root of a drive and are not programs.
const DRIVE_ROOT_NAMES: &[&str] = &[
    "$recycle.bin",
    "$windows.~bt",
    "$windows.~ws",
    "boot",
    "config.msi",
    "documents and settings",
    "efi",
    "games",
    "msocache",
    "onedrivetemp",
    "perflogs",
    "program files",
    "program files (arm)",
    "program files (x86)",
    "programdata",
    "programs",
    "recovery",
    "steamlibrary",
    "system volume information",
    "users",
    "windows",
    "windows.old",
    "windowsapps",
    "xboxgames",
];

fn check_key(key: &str) -> Result<(), Refusal> {
    let bytes = key.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    // A second colon would address an alternate data stream.
    if !drive || key[2..].contains(':') {
        return Err(Refusal::NotLocal);
    }
    let parts: Vec<&str> = key.split('\\').collect();
    if parts.len() < 2 {
        return Err(Refusal::Essential);
    }
    if parts.len() == 2 && DRIVE_ROOT_NAMES.contains(&parts[1]) {
        return Err(Refusal::Essential);
    }
    let rules = rules();
    if rules.own.iter().any(|o| within(o, key) || within(key, o)) {
        return Err(Refusal::Uproot);
    }
    if rules.anchors.iter().any(|a| within(a, key)) {
        return Err(Refusal::Essential);
    }
    // Profiles of other users, and the folders directly inside them.
    if parts[1] == "users" && parts.len() <= 3 {
        return Err(Refusal::Essential);
    }
    let allowed = rules.exceptions.iter().any(|e| key != e && within(key, e));
    if !allowed {
        // `within(o, key)`: the folder above something Windows owns.
        if rules.owned.iter().any(|o| within(key, o) || within(o, key)) {
            return Err(Refusal::WindowsOwned);
        }
    }
    Ok(())
}

/// Checks a file or folder before it is offered or removed.
pub fn check_path(path: &Path) -> Result<(), Refusal> {
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err(Refusal::NotLocal);
    }
    let long = crate::paths::long_path(path);
    check_key(&norm(&long))?;
    // The folder it is in may be a junction that leads somewhere protected. The
    // last part is not resolved: a link is removed itself, never its target.
    if let (Some(parent), Some(name)) = (long.parent(), long.file_name()) {
        if let Ok(real) = std::fs::canonicalize(parent) {
            check_key(&norm(real.join(name)))?;
        }
    }
    Ok(())
}

/// Vendors and Windows features directly under `Software`.
const SOFTWARE_OWNED: &[&str] = &[
    "classes",
    "clients",
    "microsoft",
    "odbc",
    "openssh",
    "partner",
    "policies",
    "registeredapplications",
    "setup",
    "windows",
    "wow6432node",
];

/// Containers directly under `Classes`.
const CLASSES_OWNED: &[&str] = &[
    "*",
    "activatableclasses",
    "allfilesystemobjects",
    "appid",
    "applications",
    "clsid",
    "directory",
    "drive",
    "exefile",
    "extensions",
    "file",
    "folder",
    "http",
    "https",
    "installer",
    "interface",
    "lnkfile",
    "local settings",
    "mime",
    "packagedcom",
    "protocols",
    "record",
    "systemfileassociations",
    "typelib",
    "unknown",
    "wow6432node",
];

/// File and link types that Windows itself defines. A program may have taken one
/// over, but deleting the whole type would break opening such files.
fn is_windows_class(class: &str) -> bool {
    const STEMS: &[&str] = &[
        "bat", "cmd", "com", "cpl", "css", "dll", "fon", "gif", "hlp", "htm", "html", "icm", "inf",
        "ini", "jpeg", "jpg", "js", "jse", "msc", "msi", "msstyles", "otf", "pif", "png", "ps1",
        "reg", "rtf", "scr", "shtml", "svg", "sys", "theme", "ttc", "ttf", "txt", "vbe", "vbs",
        "wsf", "wsh", "xht", "xhtml", "xml", "xsl",
    ];
    const NAMES: &[&str] = &[
        "cabfolder",
        "chm.file",
        "compressedfolder",
        "ftp",
        "internetshortcut",
        "ldap",
        "mailto",
        "msi.package",
        "msi.patch",
        "paint.picture",
        "shell",
        "sms",
        "tel",
        "telnet",
        "webcal",
    ];
    class
        .strip_suffix("file")
        .is_some_and(|s| STEMS.contains(&s))
        || NAMES.contains(&class)
        || ["microsoft.", "ms-", "windows.", "wmp11."]
            .iter()
            .any(|prefix| class.starts_with(prefix))
}

fn is_packed_guid(text: &str) -> bool {
    text.len() == 32 && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// Whether an extension such as `.mp4` holds nothing but the names of programs
/// that open it. Windows keeps much more there for the types it knows itself.
fn only_names_classes(key: &RegLocation) -> bool {
    let Ok(opened) = registry::open(key) else {
        return true;
    };
    let named = |k: &winreg::RegKey| k.enum_values().flatten().any(|(name, _)| !name.is_empty());
    !named(&opened)
        && opened.enum_keys().flatten().all(|name| {
            let list = name.eq_ignore_ascii_case("OpenWithProgids");
            registry::open(&key.child(&name)).is_ok_and(|sub| {
                sub.enum_keys().next().is_none() && (list || sub.enum_values().next().is_none())
            })
        })
}

/// Whether a whole registry key may be deleted.
pub fn check_reg_key(key: &RegLocation) -> Result<(), Refusal> {
    let path = key.path.to_lowercase();
    let mut parts: Vec<&str> = path.split('\\').collect();
    if parts.iter().any(|p| p.is_empty()) {
        return Err(Refusal::Essential);
    }
    if key.hive == Hive::Hklm && parts[0] == "system" {
        return match parts.as_slice() {
            ["system", "currentcontrolset", "services", "eventlog", _, _] => Ok(()),
            _ => Err(Refusal::WindowsOwned),
        };
    }
    if parts[0] != "software" {
        return Err(Refusal::WindowsOwned);
    }
    parts.remove(0);
    if parts.first() == Some(&"wow6432node") {
        parts.remove(0);
    }
    if parts.first() == Some(&"classes") {
        parts.remove(0);
        if parts.first() == Some(&"wow6432node") {
            parts.remove(0);
        }
        return match parts.as_slice() {
            [class]
                if !class.starts_with('.')
                    && !CLASSES_OWNED.contains(class)
                    && !is_windows_class(class) =>
            {
                Ok(())
            }
            ["clsid" | "applications" | "typelib" | "appid", _] => Ok(()),
            ["installer", "products" | "features", id] if is_packed_guid(id) => Ok(()),
            [extension] if extension.starts_with('.') && only_names_classes(key) => Ok(()),
            [_, "shellex", "contextmenuhandlers" | "dragdrophandlers" | "propertysheethandlers", _]
            | ["directory", "background", "shellex", "contextmenuhandlers", _]
            | ["*" | "directory" | "folder" | "drive" | "allfilesystemobjects", "shell", _]
            | ["directory", "background", "shell", _] => Ok(()),
            _ => Err(Refusal::WindowsOwned),
        };
    }
    match parts.as_slice() {
        [] => Err(Refusal::Essential),
        ["microsoft", "windows", "currentversion", "uninstall" | "app paths", _] => Ok(()),
        ["microsoft", "windows", "currentversion", "installer", "userdata", _, "products", id]
            if is_packed_guid(id) =>
        {
            Ok(())
        }
        [first, ..] if SOFTWARE_OWNED.contains(first) => Err(Refusal::WindowsOwned),
        _ => Ok(()),
    }
}

/// Keys from which single values may be deleted.
pub fn check_reg_value(key: &RegLocation) -> Result<(), Refusal> {
    const ALLOWED: &[&str] = &[
        "software\\microsoft\\windows\\currentversion\\run",
        "software\\microsoft\\windows\\currentversion\\runonce",
        "software\\wow6432node\\microsoft\\windows\\currentversion\\run",
        "software\\wow6432node\\microsoft\\windows\\currentversion\\runonce",
        "software\\microsoft\\windows\\currentversion\\explorer\\startupapproved\\run",
        "software\\microsoft\\windows\\currentversion\\explorer\\startupapproved\\run32",
        "software\\registeredapplications",
        "software\\wow6432node\\registeredapplications",
        "software\\classes\\local settings\\software\\microsoft\\windows\\shell\\muicache",
        "software\\microsoft\\windows nt\\currentversion\\appcompatflags\\layers",
        "software\\microsoft\\windows nt\\currentversion\\appcompatflags\\compatibility assistant\\store",
        "system\\currentcontrolset\\services\\sharedaccess\\parameters\\firewallpolicy\\firewallrules",
    ];
    let path = key.path.to_lowercase();
    // `.mp4` and its list of programs: the scanner takes out single names.
    let extension = path
        .strip_prefix("software\\classes\\.")
        .map(|rest| rest.strip_suffix("\\openwithprogids").unwrap_or(rest))
        .is_some_and(|name| !name.is_empty() && !name.contains('\\'));
    if extension || ALLOWED.contains(&path.as_str()) {
        Ok(())
    } else {
        Err(Refusal::WindowsOwned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(path: impl AsRef<Path>) -> bool {
        check_path(path.as_ref()).is_err()
    }

    #[test]
    fn windows_and_profile_folders_are_untouchable() {
        let d = dirs();
        for path in [
            PathBuf::from("C:\\"),
            "C:".into(),
            "C:\\Users".into(),
            "C:\\Users\\Someone".into(),
            d.windows.clone(),
            d.windows.join("System32\\drivers\\x.sys"),
            d.windows.join("SysWOW64"),
            d.program_files[0].clone(),
            d.program_files[0].join("WindowsApps\\Foo_1.0"),
            d.program_files[0].join("Microsoft\\EdgeWebView\\Application"),
            d.common_files[0].clone(),
            d.common_files[0].join("microsoft shared\\ink"),
            d.program_data.clone(),
            d.program_data.join("Microsoft"),
            d.program_data.join("Microsoft\\Windows"),
            d.profile.clone(),
            d.profile.join("AppData"),
            d.roaming.clone(),
            d.roaming.join("Microsoft\\Windows"),
            d.local.join("Programs"),
            d.local.join("Packages"),
            d.temp.clone(),
            d.start_menus[0].clone(),
            d.startups[0].clone(),
        ] {
            assert!(refused(&path), "must be refused: {}", path.display());
        }
        for path in &d.user_content {
            assert!(refused(path), "must be refused: {}", path.display());
        }
    }

    #[test]
    fn tricky_spellings_are_refused() {
        let d = dirs();
        let windows = d.windows.to_string_lossy();
        assert!(refused(windows.to_uppercase()));
        assert!(refused(windows.replace('\\', "/") + "/"));
        assert!(refused(format!("\\\\?\\{windows}\\System32")));
        assert!(refused(d.program_files[0].join("Foo\\..\\..\\Windows")));
        assert!(refused("C:\\PROGRA~1"));
        assert!(refused("\\\\server\\share\\App"));
        assert!(refused("relative\\App"));
        assert!(refused("C:\\App\\file.txt:stream"));
    }

    #[test]
    fn program_folders_are_allowed() {
        let d = dirs();
        for path in [
            d.program_files[0].join("Foo"),
            d.common_files[0].join("Foo"),
            d.program_data.join("Foo"),
            d.roaming.join("Foo"),
            d.local.join("Programs\\Foo"),
            d.temp.join("Foo"),
            d.start_menus[0].join("Foo"),
            d.start_menus[0].join("Foo.lnk"),
            d.desktops[0].join("Foo.lnk"),
            d.windows.join("Prefetch\\FOO.EXE-12345678.pf"),
            "D:\\Foo".into(),
        ] {
            assert_eq!(check_path(&path), Ok(()), "{}", path.display());
        }
    }

    #[test]
    fn uproot_protects_itself() {
        assert!(refused(crate::backup::data_root()));
        assert!(refused(std::env::current_exe().unwrap()));
    }

    fn key(path: &str) -> bool {
        check_reg_key(&RegLocation::new(Hive::Hklm, path)).is_ok()
    }

    #[test]
    fn registry_containers_are_untouchable() {
        for path in [
            "",
            "SOFTWARE",
            "SOFTWARE\\",
            "SOFTWARE\\Microsoft",
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion",
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall",
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\",
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Run",
            "SOFTWARE\\WOW6432Node",
            "SOFTWARE\\WOW6432Node\\Microsoft",
            "SOFTWARE\\Classes",
            "SOFTWARE\\Classes\\CLSID",
            "SOFTWARE\\Classes\\.txt",
            "SOFTWARE\\Classes\\*",
            "SOFTWARE\\Classes\\Directory\\shell",
            "SOFTWARE\\Classes\\exefile",
            "SOFTWARE\\Classes\\txtfile",
            "SOFTWARE\\Classes\\mailto",
            "SOFTWARE\\Classes\\ms-settings",
            "SOFTWARE\\Classes\\Installer\\Products",
            "SOFTWARE\\Policies\\Foo",
            "SYSTEM",
            "SYSTEM\\CurrentControlSet\\Services",
            "SYSTEM\\CurrentControlSet\\Services\\Tcpip",
            "SAM\\SAM",
        ] {
            assert!(!key(path), "must be refused: {path:?}");
        }
    }

    #[test]
    fn single_names_are_taken_out_of_extensions_only() {
        let value = |path: &str| check_reg_value(&RegLocation::new(Hive::Hkcu, path)).is_ok();
        assert!(value("Software\\Classes\\.mp4"));
        assert!(value("Software\\Classes\\.mp4\\OpenWithProgids"));
        for path in [
            "Software\\Classes",
            "Software\\Classes\\.",
            "Software\\Classes\\.mp4\\ShellNew",
            "Software\\Classes\\txtfile",
            "Software\\Classes\\CLSID\\{1}",
        ] {
            assert!(!value(path), "must be refused: {path}");
        }
    }

    #[test]
    fn program_keys_are_allowed() {
        for path in [
            "SOFTWARE\\Foo",
            "SOFTWARE\\Foo\\Bar",
            "SOFTWARE\\WOW6432Node\\Foo",
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Foo",
            "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\App Paths\\foo.exe",
            "SOFTWARE\\Classes\\Foo.Document",
            "SOFTWARE\\Classes\\CLSID\\{1}",
            "SOFTWARE\\Classes\\Directory\\shell\\Foo",
            "SOFTWARE\\Classes\\Installer\\Products\\0123456789ABCDEF0123456789ABCDEF",
        ] {
            assert!(key(path), "must be allowed: {path}");
        }
    }
}
