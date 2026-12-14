//! Microsoft Store (MSIX/AppX) packages.

use crate::model::{Guard, HiddenReason, Program, ProgramKind};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use windows::core::HSTRING;
use windows::ApplicationModel::{Package, PackageSignatureKind};
use windows::Management::Deployment::PackageManager;

/// Packages of the current user, without frameworks and resource packs.
pub fn list() -> Result<Vec<Program>> {
    crate::shell::init_com();
    let packages = PackageManager::new()?.FindPackagesByUserSecurityId(&HSTRING::new())?;
    Ok(packages
        .into_iter()
        .filter_map(|p| describe(&p).ok()?)
        .collect())
}

/// Store packages that are not marked as part of Windows, yet Windows needs them.
fn guard_for(package_name: &str, system: bool) -> Guard {
    const NEEDED: &[&str] = &[
        "microsoft.desktopappinstaller",
        "microsoft.languageexperiencepack",
        "microsoft.microsoftedge",
        "microsoft.sechealthui",
        "microsoft.storepurchaseapp",
        "microsoft.windowsappruntime",
        "microsoft.windowsstore",
        "microsoft.winget.source",
        "microsoftwindows.",
    ];
    const USEFUL: &[&str] = &[
        "aimgr",
        "appup.intelgraphicsexperience",
        "microsoft.gamingservices",
        "microsoft.heifimageextension",
        "microsoft.hevcvideoextension",
        "microsoft.vp9videoextensions",
        "microsoft.webmediaextensions",
        "microsoft.webpimageextension",
        "microsoft.xboxidentityprovider",
        "nvidiacorp.",
        "realteksemiconductorcorp.",
    ];
    let name = package_name.to_lowercase();
    let listed = |list: &[&str]| list.iter().any(|prefix| name.starts_with(prefix));
    if system || listed(NEEDED) {
        Guard::Blocked
    } else if listed(USEFUL) {
        Guard::Caution
    } else {
        Guard::None
    }
}

fn describe(package: &Package) -> windows::core::Result<Option<Program>> {
    if package.IsFramework()? || package.IsResourcePackage()? || package.IsBundle()? {
        return Ok(None);
    }
    let id = package.Id()?;
    let full_name = id.FullName()?.to_string_lossy();
    let family = id.FamilyName()?.to_string_lossy();
    let system = package.SignatureKind()? == PackageSignatureKind::System;
    let name = package
        .DisplayName()
        .map(|n| n.to_string_lossy())
        .ok()
        .filter(|n| !n.trim().is_empty() && !n.starts_with("ms-resource:"))
        .unwrap_or(id.Name()?.to_string_lossy());
    let version = id
        .Version()
        .map(|v| format!("{}.{}.{}.{}", v.Major, v.Minor, v.Build, v.Revision))
        .unwrap_or_default();
    Ok(Some(Program {
        id: format!("appx:{full_name}"),
        name,
        publisher: package
            .PublisherDisplayName()
            .map(|p| p.to_string_lossy())
            .ok()
            .filter(|p| !p.starts_with("ms-resource:"))
            .unwrap_or_default(),
        version,
        install_date: package
            .InstalledDate()
            .map(|d| date_from_ticks(d.UniversalTime))
            .unwrap_or_default(),
        size_bytes: None,
        kind: ProgramKind::Store,
        hidden: system.then_some(HiddenReason::SystemApp),
        guard: guard_for(&id.Name()?.to_string_lossy(), system),
        role: None,
        broken: false,
        install_location: package
            .InstalledPath()
            .ok()
            .map(|p| PathBuf::from(p.to_string_lossy())),
        uninstall_string: String::new(),
        quiet_uninstall_string: String::new(),
        product_code: None,
        reg: None,
        display_icon: package
            .Logo()
            .and_then(|uri| uri.RawUri())
            .map(|u| u.to_string_lossy())
            .unwrap_or_default(),
        package_full_name: Some(full_name),
        package_family: Some(family),
    }))
}

/// Converts 100-nanosecond steps since 1601 to `YYYY-MM-DD`.
fn date_from_ticks(ticks: i64) -> String {
    const UNIX_EPOCH_DAYS: i64 = 134_774;
    if ticks <= 0 {
        return String::new();
    }
    date_from_days(ticks / 864_000_000_000 - UNIX_EPOCH_DAYS)
}

/// Days since 1970 to a calendar date (Howard Hinnant's algorithm).
pub(crate) fn date_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

pub fn is_installed(full_name: &str) -> bool {
    crate::shell::init_com();
    let find = || -> windows::core::Result<Package> {
        PackageManager::new()?
            .FindPackageByUserSecurityIdPackageFullName(&HSTRING::new(), &HSTRING::from(full_name))
    };
    find().is_ok()
}

/// Removes a package for the current user and waits for the result.
pub fn remove(full_name: &str) -> Result<()> {
    crate::shell::init_com();
    let result = PackageManager::new()?
        .RemovePackageAsync(&HSTRING::from(full_name))?
        .get()?;
    let code = result.ExtendedErrorCode()?;
    if code.is_err() {
        let text = result.ErrorText()?.to_string_lossy();
        bail!(
            "{}",
            if text.is_empty() {
                code.message()
            } else {
                text
            }
        );
    }
    Ok(())
}

/// Finds the actual image behind a package logo. Manifests name `Logo.png`, but
/// the files are called `Logo.scale-200.png` and so on.
pub fn logo_file(uri: &str) -> Option<PathBuf> {
    let path = PathBuf::from(uri.trim_start_matches("file:///").replace('/', "\\"));
    if path.is_file() {
        return Some(path);
    }
    let stem = path.file_stem()?.to_string_lossy().to_lowercase();
    let mut best: Option<(u64, PathBuf)> = None;
    for entry in std::fs::read_dir(path.parent()?).ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_lowercase();
        if !name.starts_with(&format!("{stem}.")) || !name.ends_with(".png") {
            continue;
        }
        if name.contains("contrast-") || name.contains("altform-lightunplated") {
            continue;
        }
        let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
        // The largest one that is still an icon and not a poster.
        if size < 200_000 && best.as_ref().is_none_or(|(s, _)| size > *s) {
            best = Some((size, entry.path()));
        }
    }
    best.map(|(_, path)| path)
}

/// Data folder of a package, which Windows normally removes with it.
pub fn data_folder(family: &str) -> Option<PathBuf> {
    let valid = !family.is_empty() && !family.contains(['\\', '/', ':', '.']) || is_family(family);
    valid.then(|| {
        crate::paths::dirs()
            .local
            .join("Packages")
            .join(Path::new(family))
    })
}

fn is_family(text: &str) -> bool {
    text.rsplit_once('_').is_some_and(|(name, hash)| {
        hash.len() == 13
            && hash.chars().all(|c| c.is_ascii_alphanumeric())
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
            && !name.contains("..")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_dates() {
        assert_eq!(date_from_days(0), "1970-01-01");
        assert_eq!(date_from_days(19_782), "2024-02-29");
        assert_eq!(date_from_ticks(0), "");
    }

    #[test]
    fn package_data_needs_a_real_family_name() {
        assert!(data_folder("Vendor.App_8wekyb3d8bbwe").is_some());
        assert!(data_folder("..").is_none());
        assert!(data_folder("").is_none());
        assert!(data_folder("a\\b").is_none());
    }
}
