//! The parts that need administrator rights: services, scheduled tasks, folders
//! that lock everyone out, and the protection of the backups. Run it from an
//! administrator terminal:
//!
//! ```text
//! cargo test -p uproot-core --test elevated -- --ignored
//! ```

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use uproot_core::fingerprint::Fingerprint;
use uproot_core::model::*;
use uproot_core::paths::{dirs, system32};
use uproot_core::remove::{remove, Options};
use uproot_core::{backup, inventory, registry, scan, system};

const NAME: &str = "UprootTestElevated";

fn run(tool: &str, args: &[&str]) -> bool {
    Command::new(system32(tool))
        .args(args)
        .output()
        .is_ok_and(|o| o.status.success())
}

struct Fake {
    folder: PathBuf,
    locked: PathBuf,
    entry: RegLocation,
    service: RegLocation,
}

impl Fake {
    fn install() -> Self {
        let folder = dirs().program_files[0].join(NAME);
        let this = Self {
            locked: folder.join("locked"),
            entry: RegLocation::new(Hive::Hklm, registry::UNINSTALL).child(NAME),
            service: RegLocation::new(Hive::Hklm, "SYSTEM\\CurrentControlSet\\Services")
                .child(NAME),
            folder,
        };
        this.clean();
        fs::create_dir_all(&this.locked).unwrap();
        fs::write(this.locked.join("secret.txt"), "x").unwrap();
        let exe = this.folder.join(format!("{NAME}.exe"));
        // Neither the service nor the task is ever started.
        fs::write(&exe, b"MZ not a real program").unwrap();
        let exe = exe.to_string_lossy().into_owned();
        let quoted = format!("\"{exe}\"");

        let key = this.entry.display();
        for (name, value) in [
            ("DisplayName", NAME),
            ("InstallLocation", this.folder.to_str().unwrap()),
        ] {
            assert!(run(
                "reg.exe",
                &["add", &key, "/v", name, "/d", value, "/f"]
            ));
        }
        assert!(run(
            "sc.exe",
            &["create", NAME, "binPath=", &quoted, "start=", "demand"]
        ));
        assert!(run(
            "schtasks.exe",
            &["/Create", "/TN", NAME, "/TR", &quoted, "/SC", "ONCE", "/ST", "00:00", "/F"],
        ));
        // Only Windows itself may enter, not even administrators.
        assert!(run(
            "icacls.exe",
            &[
                this.locked.to_str().unwrap(),
                "/inheritance:r",
                "/grant:r",
                "*S-1-5-18:(OI)(CI)F",
            ],
        ));
        this
    }

    fn task_exists(&self) -> bool {
        run("schtasks.exe", &["/Query", "/TN", NAME])
    }

    fn clean(&self) {
        let _ = system::force_access(&self.locked);
        let _ = system::force_access(&self.locked.join("secret.txt"));
        let _ = fs::remove_dir_all(&self.folder);
        run("sc.exe", &["delete", NAME]);
        run("schtasks.exe", &["/Delete", "/TN", NAME, "/F"]);
        let _ = registry::delete_key(&self.entry);
        let _ = registry::delete_key(&self.service);
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.clean();
    }
}

#[test]
#[ignore = "needs administrator rights"]
fn eradicates_and_restores_a_program_with_a_service() {
    assert!(system::is_elevated(), "run this as administrator");
    system::enable_privileges();
    let fake = Fake::install();
    let all = inventory::list();
    let program = all.iter().find(|p| p.name == NAME).expect("must be listed");
    let print = Fingerprint::capture(program, &all);

    let items: Vec<Leftover> = scan::scan(&print, Mode::Eradicate)
        .into_iter()
        .filter(|l| l.preselected)
        .collect();
    let has = |category| items.iter().any(|i| i.category == category);
    assert!(has(Category::Files) && has(Category::Registry));
    assert!(has(Category::Services), "{items:#?}");
    assert!(has(Category::Tasks), "{items:#?}");

    let options = Options {
        mode: Mode::Eradicate,
        permanent: false,
        keep_personal: true,
    };
    let report = remove(&print, &items, options, |_, _| {}).unwrap();
    assert!(report.failed.is_empty(), "{:#?}", report.failed);
    assert!(
        report.after_restart.is_empty(),
        "{:#?}",
        report.after_restart
    );
    assert!(!fake.folder.exists());
    assert!(!registry::exists(&fake.entry));
    assert!(!registry::exists(&fake.service));
    assert!(!fake.task_exists());

    // Ordinary users may not touch what is later restored with full rights.
    let root = backup::data_root();
    let access = Command::new(system32("icacls.exe"))
        .arg(&root)
        .output()
        .unwrap();
    let access = String::from_utf8_lossy(&access.stdout).into_owned();
    assert_eq!(access.matches(":(").count(), 2, "{access}");

    let failures = backup::restore(&report.backup_id.unwrap()).unwrap();
    assert!(failures.is_empty(), "{failures:#?}");
    assert!(fake.folder.join(format!("{NAME}.exe")).exists());
    assert!(registry::exists(&fake.entry) && registry::exists(&fake.service));
    assert!(fake.task_exists());
}
