//! Installs a made-up program for the current user, then uninstalls it, removes
//! its leftovers and restores them. Touches nothing but its own names.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Mutex;
use uproot_core::fingerprint::Fingerprint;
use uproot_core::model::*;
use uproot_core::paths::dirs;
use uproot_core::remove::{remove, Options};
use uproot_core::uninstall::{run_official, Outcome};
use uproot_core::{backup, inventory, registry, scan};
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

/// The tests share the registry and the backup folder.
static SERIAL: Mutex<()> = Mutex::new(());

struct FakeProgram {
    name: String,
    folder: PathBuf,
    data: PathBuf,
    key: RegLocation,
    software: RegLocation,
}

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

impl FakeProgram {
    fn install(name: &str) -> Self {
        let this = Self {
            name: name.to_string(),
            folder: dirs().local.join("Programs").join(name),
            data: dirs().roaming.join(name),
            key: RegLocation::new(Hive::Hkcu, registry::UNINSTALL).child(name),
            software: RegLocation::new(Hive::Hkcu, format!("Software\\{name}")),
        };
        this.clean();
        fs::create_dir_all(this.folder.join("bin")).unwrap();
        fs::write(this.exe(), b"MZ not a real program").unwrap();
        fs::write(this.folder.join("bin\\data.bin"), vec![7u8; 5000]).unwrap();
        let mut readonly = fs::metadata(this.folder.join("bin\\data.bin"))
            .unwrap()
            .permissions();
        readonly.set_readonly(true);
        fs::set_permissions(this.folder.join("bin\\data.bin"), readonly).unwrap();
        fs::create_dir_all(&this.data).unwrap();
        fs::write(this.data.join("settings.json"), "{}").unwrap();

        let user = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = user.create_subkey(&this.key.path).unwrap();
        key.set_value("DisplayName", &format!("{name} 1.2.3 (x64)"))
            .unwrap();
        key.set_value("DisplayVersion", &"1.2.3").unwrap();
        key.set_value("InstallLocation", &this.folder.to_string_lossy().as_ref())
            .unwrap();
        // This uninstaller removes the program file and its entry, nothing else.
        key.set_value(
            "UninstallString",
            &format!(
                "cmd.exe /c del \"{}\" & reg delete \"HKCU\\{}\" /f",
                this.exe().display(),
                this.key.path
            ),
        )
        .unwrap();
        let (software, _) = user.create_subkey(&this.software.path).unwrap();
        software.set_value("Language", &"ar").unwrap();
        let (run, _) = user.create_subkey(RUN).unwrap();
        run.set_value(name, &format!("\"{}\" --tray", this.exe().display()))
            .unwrap();
        this
    }

    fn exe(&self) -> PathBuf {
        self.folder.join(format!("{}.exe", self.name))
    }

    fn run_value(&self) -> Option<String> {
        RegKey::predef(HKEY_CURRENT_USER)
            .open_subkey(RUN)
            .ok()?
            .get_value(&self.name)
            .ok()
    }

    fn fingerprint(&self) -> Fingerprint {
        let all = inventory::list();
        let program = all
            .iter()
            .find(|p| p.id == format!("hkcu:{}", self.name))
            .expect("the program must be listed");
        Fingerprint::capture(program, &all)
    }

    fn clean(&self) {
        unlock(&self.folder);
        let _ = fs::remove_dir_all(&self.folder);
        let _ = fs::remove_dir_all(&self.data);
        let _ = registry::delete_key(&self.key);
        let _ = registry::delete_key(&self.software);
        if let Ok(run) = registry::open_write(&RegLocation::new(Hive::Hkcu, RUN)) {
            let _ = run.delete_value(&self.name);
        }
    }
}

fn unlock(folder: &Path) {
    uproot_core::system::clear_attributes(&folder.join("bin\\data.bin"));
}

impl Drop for FakeProgram {
    fn drop(&mut self) {
        self.clean();
    }
}

fn preselected(print: &Fingerprint, mode: Mode) -> Vec<Leftover> {
    scan::scan(print, mode)
        .into_iter()
        .filter(|l| l.preselected)
        .collect()
}

fn shown(items: &[Leftover]) -> String {
    items
        .iter()
        .map(|i| i.display.to_lowercase() + "\n")
        .collect()
}

#[test]
fn uninstall_remove_and_restore() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fake = FakeProgram::install("UprootTestRocket");
    let print = fake.fingerprint();
    assert!(print.still_installed());

    let skip = AtomicBool::new(false);
    let outcome = run_official(&print, Mode::Standard, &skip).unwrap();
    assert_eq!(outcome, Outcome::Removed);
    assert!(!registry::exists(&fake.key));
    assert!(fake.folder.exists(), "the test needs leftovers");

    // The standard scan finds only what certainly belongs to the program.
    let certain = shown(&preselected(&print, Mode::Standard));
    assert!(certain.contains(&fake.folder.to_string_lossy().to_lowercase()));
    assert!(certain.contains("currentversion\\run"));
    assert!(!certain.contains(&fake.data.to_string_lossy().to_lowercase()));

    // The deep scan adds settings found by name.
    let items = preselected(&print, Mode::Deep);
    let all = shown(&items);
    assert!(
        all.contains(&fake.data.to_string_lossy().to_lowercase()),
        "{all}"
    );
    assert!(
        all.contains(&fake.software.display().to_lowercase()),
        "{all}"
    );
    assert!(items.iter().any(|i| i.size_bytes >= 5000));

    let options = Options {
        mode: Mode::Deep,
        permanent: false,
        keep_personal: true,
    };
    let report = remove(&print, &items, options, |_, _| {}).unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.removed, items.len());
    assert!(!fake.folder.exists() && !fake.data.exists());
    assert!(!registry::exists(&fake.software) && fake.run_value().is_none());
    assert!(
        preselected(&print, Mode::Deep).is_empty(),
        "nothing may remain"
    );

    let id = report.backup_id.unwrap();
    assert!(backup::list().iter().any(|b| b.id == id));
    let failures = backup::restore(&id).unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(
        fs::read(fake.folder.join("bin\\data.bin")).unwrap().len(),
        5000
    );
    assert!(fake.data.join("settings.json").exists());
    assert!(registry::exists(&fake.software));
    assert!(fake.run_value().unwrap().ends_with("--tray"));
    assert!(!backup::list().iter().any(|b| b.id == id));
}

#[test]
fn the_users_own_files_stay() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fake = FakeProgram::install("UprootTestSaves");
    let print = fake.fingerprint();
    run_official(&print, Mode::Standard, &AtomicBool::new(false)).unwrap();
    let saves = fake.data.join("Saved Games");
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("slot1.bin"), "hours of play").unwrap();

    for mode in [Mode::Deep, Mode::Eradicate] {
        let items = scan::scan(&print, mode);
        let path = fake.data.to_string_lossy();
        let data = items.iter().find(|i| i.display == path).unwrap();
        assert!(data.preselected);
        assert_eq!(data.personal.as_deref(), saves.to_str());
        assert!(data.personal_bytes > 0 && data.personal_bytes < data.size_bytes);
        let path = fake.folder.to_string_lossy();
        let folder = items.iter().find(|i| i.display == path).unwrap();
        assert!(folder.preselected && folder.personal.is_none());
    }

    let options = |keep_personal| Options {
        mode: Mode::Deep,
        permanent: false,
        keep_personal,
    };
    let items = preselected(&print, Mode::Deep);
    let report = remove(&print, &items, options(true), |_, _| {}).unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert_eq!(report.kept, [saves.to_string_lossy()]);
    assert!(saves.join("slot1.bin").exists());
    assert!(!fake.data.join("settings.json").exists() && !fake.folder.exists());
    let failures = backup::restore(&report.backup_id.unwrap()).unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    assert!(fake.data.join("settings.json").exists() && saves.join("slot1.bin").exists());

    // Only if the user wants it.
    let report = remove(&print, &items, options(false), |_, _| {}).unwrap();
    assert!(report.kept.is_empty() && !fake.data.exists());
    backup::delete(&report.backup_id.unwrap()).unwrap();

    // With nothing but the user's files in it, the folder is left alone.
    fs::create_dir_all(&saves).unwrap();
    fs::write(saves.join("slot1.bin"), "hours of play").unwrap();
    let path = fake.data.to_string_lossy();
    let items = scan::scan(&print, Mode::Deep);
    assert!(items.iter().any(|i| i.display == path && !i.preselected));
}

#[test]
fn leftovers_of_a_program_removed_long_ago_are_found_by_name() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fake = FakeProgram::install("UprootTestGone");
    // While it is installed, its name belongs to it.
    assert!(Fingerprint::of_removed("uproottestgone", &inventory::list()).is_none());

    unlock(&fake.folder);
    fs::remove_dir_all(&fake.folder).unwrap();
    registry::delete_key(&fake.key).unwrap();
    // In the way of `AppData\Roaming\Mozilla\Firefox`.
    let vendor = dirs().local.join("UprootTestVendor");
    fs::create_dir_all(vendor.join("UprootTestGone")).unwrap();

    let print = Fingerprint::of_removed("UprootTestGone", &inventory::list()).unwrap();
    let items = scan::scan(&print, Mode::Eradicate);
    let _ = fs::remove_dir_all(&vendor);
    let inside = vendor.join("UprootTestGone");
    let nested = items
        .iter()
        .find(|i| i.display == inside.to_string_lossy())
        .unwrap();
    assert!(!nested.preselected);

    let chosen: Vec<_> = items.into_iter().filter(|i| i.preselected).collect();
    let all = shown(&chosen);
    assert!(all.contains(&fake.data.to_string_lossy().to_lowercase()));
    assert!(all.contains(&fake.software.display().to_lowercase()));
    assert!(all.contains("currentversion\\run"), "{all}");
    assert_eq!(chosen.len(), 3, "{all}");

    let options = Options {
        mode: Mode::Deep,
        permanent: false,
        keep_personal: true,
    };
    let report = remove(&print, &chosen, options, |_, _| {}).unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(!fake.data.exists() && fake.run_value().is_none());
    backup::delete(&report.backup_id.unwrap()).unwrap();
}

#[test]
fn file_types_are_freed_but_not_those_of_others() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fake = FakeProgram::install("UprootTestTypes");
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let class = |name: &str| RegLocation::new(Hive::Hkcu, format!("Software\\Classes\\{name}"));
    let (own, other) = ("UprootTestTypes.Document", "UprootTestOther.Document");
    let (only, shared) = (class(".uproottest1"), class(".uproottest2"));
    let command = format!("\"{}\" \"%1\"", fake.exe().display());
    user.create_subkey(format!("{}\\shell\\open\\command", class(own).path))
        .unwrap()
        .0
        .set_value("", &command)
        .unwrap();
    for (key, names) in [(&only, vec![own]), (&shared, vec![own, other])] {
        let (key, _) = user.create_subkey(&key.path).unwrap();
        key.set_value("", &own).unwrap();
        let (list, _) = key.create_subkey("OpenWithProgids").unwrap();
        for name in names {
            list.set_value(name, &"").unwrap();
        }
    }

    // The uninstaller removes the document type and forgets the extensions.
    let print = fake.fingerprint();
    run_official(&print, Mode::Standard, &AtomicBool::new(false)).unwrap();
    registry::delete_key(&class(own)).unwrap();
    let items = preselected(&print, Mode::Standard);
    let options = Options {
        mode: Mode::Standard,
        permanent: false,
        keep_personal: true,
    };
    let report = remove(&print, &items, options, |_, _| {}).unwrap();
    let gone = !registry::exists(&only);
    let left = registry::open(&shared).map(|k| k.get_value::<String, _>("").is_ok());
    let list = registry::open(&shared.child("OpenWithProgids")).unwrap();
    let names: Vec<String> = list.enum_values().flatten().map(|v| v.0).collect();
    let failures = backup::restore(&report.backup_id.unwrap()).unwrap();
    let back = registry::exists(&only.child("OpenWithProgids"));
    for key in [&only, &shared] {
        let _ = registry::delete_key(key);
    }
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(gone && !left.unwrap(), "{}", shown(&items));
    assert_eq!(names, [other]);
    assert!(failures.is_empty() && back, "{failures:?}");
}

#[test]
fn an_interrupted_uninstall_is_noticed() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fake = FakeProgram::install("UprootTestStubborn");
    let key = registry::open_write(&fake.key).unwrap();
    key.set_value("UninstallString", &"cmd.exe /c exit 1602")
        .unwrap();
    let print = fake.fingerprint();
    let outcome = run_official(&print, Mode::Standard, &AtomicBool::new(false)).unwrap();
    assert_eq!(outcome, Outcome::StillInstalled);
}

#[test]
fn a_locked_file_does_not_stop_the_rest() {
    use std::os::windows::fs::OpenOptionsExt;
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fake = FakeProgram::install("UprootTestLocked");
    let print = fake.fingerprint();
    let items = preselected(&print, Mode::Eradicate);
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(fake.data.join("settings.json"))
        .unwrap();
    let options = Options {
        mode: Mode::Eradicate,
        permanent: false,
        keep_personal: true,
    };
    let report = remove(&print, &items, options, |_, _| {}).unwrap();
    // Reported either way: moved at the next restart, or not possible.
    assert_eq!(report.failed.len() + report.after_restart.len(), 1);
    assert!(!fake.folder.exists());
    assert!(fake.data.join("settings.json").exists());
    drop(locked);
    let failures = backup::restore(&report.backup_id.unwrap()).unwrap();
    assert!(failures.is_empty(), "{failures:?}");
    assert!(fake.exe().exists() && fake.data.join("settings.json").exists());
}

#[test]
fn permanent_removal_leaves_no_backup() {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fake = FakeProgram::install("UprootTestPermanent");
    let print = fake.fingerprint();
    let before = backup::list().len();
    let options = Options {
        mode: Mode::Eradicate,
        permanent: true,
        keep_personal: true,
    };
    let items = preselected(&print, Mode::Eradicate);
    let report = remove(&print, &items, options, |_, _| {}).unwrap();
    assert!(report.failed.is_empty(), "{:?}", report.failed);
    assert!(report.backup_id.is_none());
    assert_eq!(backup::list().len(), before);
    assert!(!fake.folder.exists() && !registry::exists(&fake.key));
}
