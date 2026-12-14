//! Installs real programs, removes them with Uproot and compares the computer
//! before and after: what was missed, and what was deleted that should not be.
//!
//! Runs only inside Windows Sandbox, see `scripts/sandbox`. The first argument is
//! the folder with `programs.json` and `installers`, the second one the folder
//! for the reports.
//!
//! `--self-test` only reads: it compares this computer with itself.

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uproot_core::fingerprint::Fingerprint;
use uproot_core::model::*;
use uproot_core::paths::{dirs, is_reparse_point, norm, system32, within};
use uproot_core::remove::{remove, Options};
use uproot_core::{backup, inventory, process, registry, scan, services, system, uninstall};

#[derive(serde::Deserialize)]
struct Entry {
    /// Folder name below `installers`.
    id: String,
    /// Part of the name in the list of programs.
    name: String,
    args: String,
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "--self-test") {
        return self_test();
    }
    // This deletes programs. It must never run on a computer somebody uses.
    if std::env::var("USERNAME").as_deref() != Ok("WDAGUtilityAccount") {
        eprintln!("Runs only inside Windows Sandbox.");
        std::process::exit(2);
    }
    let [source, out] = args.as_slice() else {
        panic!("usage: trial <source> <out>");
    };
    let (source, out) = (Path::new(source), Path::new(out));
    let list = fs::read_to_string(source.join("programs.json")).expect("programs.json");
    let entries: Vec<Entry> = serde_json::from_str(&list).expect("valid programs.json");

    system::enable_privileges();
    let mut summary = Log::new(&out.join("summary.txt"));
    // Whether the extensions that a fresh Windows already has hold anything.
    let classes = RegLocation::new(Hive::Hkcu, "Software\\Classes");
    for name in registry::open(&classes)
        .into_iter()
        .flat_map(|k| k.enum_keys().flatten().collect::<Vec<_>>())
        .filter(|n| n.starts_with('.'))
    {
        let dump = registry::KeyDump::read(&classes.child(&name));
        summary.line(format!(
            "fresh {name}: {}",
            serde_json::to_string(&dump.ok()).unwrap()
        ));
    }
    let mut before = Snapshot::take();
    for entry in &entries {
        let mut log = Log::new(&out.join(format!("{}.txt", entry.id)));
        let verdict = match trial(entry, source, &mut log) {
            Ok(verdict) => verdict,
            Err(error) => format!("ERROR {error:#}"),
        };
        let after = Snapshot::take();
        let (missed, damaged) = compare(&before, &after, entry, &mut log);
        summary.line(format!(
            "{:28} {verdict}; left behind {missed}, lost {damaged}",
            entry.id
        ));
        before = after;
    }
    summary.line("END");
}

struct Log(fs::File);

impl Log {
    fn new(path: &Path) -> Self {
        Self(fs::File::create(path).expect("report file"))
    }

    fn line(&mut self, text: impl AsRef<str>) {
        let _ = writeln!(self.0, "{}", text.as_ref());
        let _ = self.0.flush();
    }
}

fn trial(entry: &Entry, source: &Path, log: &mut Log) -> anyhow::Result<String> {
    let known: HashSet<String> = inventory::list().into_iter().map(|p| p.id).collect();
    install(&source.join("installers").join(&entry.id), &entry.args)?;

    // Some installers end before their work is done.
    let wanted = entry.name.to_lowercase();
    let deadline = Instant::now() + Duration::from_secs(90);
    let (all, program) = loop {
        let all = inventory::list();
        let hit = all
            .iter()
            .filter(|p| p.kind == ProgramKind::Desktop && !known.contains(&p.id))
            .filter(|p| p.name.to_lowercase().contains(&wanted))
            .min_by_key(|p| p.hidden.is_some())
            .cloned();
        match hit {
            Some(program) => break (all, program),
            None if Instant::now() > deadline => anyhow::bail!("not installed"),
            None => std::thread::sleep(Duration::from_secs(2)),
        }
    };
    std::thread::sleep(Duration::from_secs(8));
    log.line(format!(
        "{} {}, {:?}",
        program.name, program.version, program.install_location
    ));

    // Only a program that has been used leaves settings and caches.
    match main_program(&program) {
        Some(exe) => {
            let started = Command::new(&exe)
                .current_dir(exe.parent().unwrap())
                .spawn();
            log.line(format!("started {}: {}", exe.display(), started.is_ok()));
            std::thread::sleep(Duration::from_secs(25));
        }
        None => {
            log.line("no program file to start");
            let code: Vec<String> = program.product_code.iter().cloned().collect();
            for (code, files) in registry::msi_files(&code) {
                log.line(format!("{code} has {} files", files.len()));
                files
                    .iter()
                    .filter(|f| !f.contains("\\bin\\"))
                    .take(40)
                    .for_each(|f| log.line(format!("  {f}")));
            }
        }
    }

    // The same steps as `begin` in the app.
    let print = Fingerprint::capture(&program, &all);
    let start = Instant::now();
    process::end_processes_in(&print.folders);
    // Nobody is there to answer questions. After a while the trial does what a
    // user would do with a window that does not help: it goes on without it.
    let skip = Arc::new(AtomicBool::new(false));
    let timer = skip.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(100));
        timer.store(true, Ordering::Relaxed);
    });
    log.line(format!(
        "command: {:?}",
        uninstall::command_for(&print, Mode::Eradicate)
    ));
    let outcome = uninstall::run_official(&print, Mode::Eradicate, &skip);
    if skip.load(Ordering::Relaxed) {
        log.line("ASKED THE USER, went on without an answer");
    }
    let folders = print.folder_keys();
    for service in services::list() {
        if folders.iter().any(|f| within(&service.image, f)) {
            let _ = services::stop(&service.name);
        }
    }
    process::end_processes_in(&print.folders);
    log.line(format!(
        "uninstaller: {outcome:?} after {:?}",
        start.elapsed()
    ));

    let start = Instant::now();
    let items = scan::scan(&print, Mode::Eradicate);
    let scan_time = start.elapsed();
    log.line(format!("scan: {} items in {scan_time:?}", items.len()));
    for item in &items {
        log.line(format!(
            "  {} {:?}/{:?} {}{}{}",
            if item.preselected { "[x]" } else { "[ ]" },
            item.confidence,
            item.reason,
            item.display,
            item.shared_with
                .as_ref()
                .map_or(String::new(), |s| format!("  <- also {s}")),
            item.personal
                .as_ref()
                .map_or(String::new(), |p| format!("  <- personal {p}")),
        ));
    }
    let options = |permanent| Options {
        mode: Mode::Eradicate,
        permanent,
        keep_personal: true,
    };

    // Remove, bring everything back, and remove it for good.
    let chosen: Vec<Leftover> = items.into_iter().filter(|i| i.preselected).collect();
    let present: Vec<&Leftover> = chosen.iter().filter(|i| exists(&i.target)).collect();
    let first = remove(&print, &chosen, options(false), |_, _| {})?;
    let mut lost = 0;
    if let Some(id) = &first.backup_id {
        for failure in backup::restore(id)? {
            log.line(format!(
                "NOT RESTORED {}: {}",
                failure.display, failure.error
            ));
            lost += 1;
        }
        for item in present.iter().filter(|i| !exists(&i.target)) {
            log.line(format!("MISSING AFTER RESTORE {}", item.display));
            lost += 1;
        }
    }
    let report = remove(&print, &chosen, options(true), |_, _| {})?;
    for failure in &report.failed {
        log.line(format!("FAILED {}: {}", failure.display, failure.error));
    }
    for item in &report.after_restart {
        log.line(format!("AFTER RESTART {item}"));
    }
    Ok(format!(
        "{:?}, {} removed, {} failed, {} after restart, {lost} not restored, scan {} ms",
        outcome.map_err(|e| e.to_string()),
        report.removed,
        report.failed.len(),
        report.after_restart.len(),
        scan_time.as_millis()
    ))
}

fn install(folder: &Path, args: &str) -> anyhow::Result<()> {
    let is = |p: &Path, kind: &str| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(kind));
    let file = fs::read_dir(folder)?
        .flatten()
        .map(|e| e.path())
        .find(|p| is(p, "exe") || is(p, "msi"))
        .ok_or_else(|| anyhow::anyhow!("no installer"))?;
    let mut command = if is(&file, "msi") {
        let mut command = Command::new(system32("msiexec.exe"));
        command.raw_arg(format!("/i \"{}\" /qn /norestart", file.display()));
        command
    } else {
        Command::new(&file)
    };
    let mut child = command.raw_arg(args).spawn()?;
    let deadline = Instant::now() + Duration::from_secs(6 * 60);
    while child.try_wait()?.is_none() {
        if Instant::now() > deadline {
            anyhow::bail!("the installer did not finish");
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    Ok(())
}

fn main_program(program: &Program) -> Option<PathBuf> {
    let icon = uproot_core::paths::split_icon(&program.display_icon).0;
    let is_program = |p: &Path| {
        let name = p
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase();
        name.ends_with(".exe")
            && !["unins", "setup", "update", "crash"]
                .iter()
                .any(|w| name.contains(w))
    };
    if icon.is_file() && is_program(&icon) {
        return Some(icon);
    }
    inventory::executables(program.install_location.as_ref()?, 3, 300)
        .into_iter()
        .filter(|p| is_program(p))
        .max_by_key(|p| fs::metadata(p).map_or(0, |m| m.len()))
}

fn exists(target: &Target) -> bool {
    match target {
        Target::Path { path, .. } => fs::symlink_metadata(path).is_ok(),
        Target::RegKey { key } => registry::exists(key),
        Target::RegValue { key, name } => {
            registry::open(key).is_ok_and(|k| k.get_raw_value(name).is_ok())
        }
        Target::PathEntry { key, entry } => registry::open(key)
            .is_ok_and(|k| registry::text(&k, "Path").split(';').any(|p| p == entry)),
        Target::Service { name } => {
            registry::exists(&RegLocation::new(Hive::Hklm, services::SERVICES).child(name))
        }
        Target::Task { file, .. } => file.exists(),
    }
}

// --------------------------------------------------------------- comparison

struct Snapshot(HashSet<String>);

impl Snapshot {
    fn take() -> Self {
        let mut all = HashSet::new();
        let d = dirs();
        let mut stack = d.program_files.clone();
        stack.extend([
            d.program_data.clone(),
            PathBuf::from("C:\\Users"),
            d.windows.join("System32\\Tasks"),
        ]);
        for entry in fs::read_dir("C:\\").into_iter().flatten().flatten() {
            all.insert(norm(entry.path()));
        }
        while let Some(folder) = stack.pop() {
            if is_noise(&norm(&folder)) {
                continue;
            }
            for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
                let path = entry.path();
                if entry.file_type().is_ok_and(|t| t.is_dir()) && !is_reparse_point(&path) {
                    stack.push(path.clone());
                }
                all.insert(norm(path));
            }
        }
        for (hive, path) in [
            (Hive::Hklm, "SOFTWARE"),
            (Hive::Hkcu, "Software"),
            (Hive::Hklm, "SYSTEM\\CurrentControlSet\\Services"),
        ] {
            let root = RegLocation::new(hive, path);
            if let Ok(key) = registry::open(&root) {
                keys(&key, &root.display().to_lowercase(), &mut all);
            }
        }
        Self(all)
    }
}

fn keys(key: &winreg::RegKey, path: &str, all: &mut HashSet<String>) {
    const LISTS: &[&str] = &[
        "\\run",
        "\\runonce",
        "\\firewallrules",
        "\\registeredapplications",
    ];
    if LISTS.iter().any(|l| path.ends_with(l)) {
        for (name, _) in key.enum_values().flatten() {
            all.insert(format!("{path} -> {}", name.to_lowercase()));
        }
    }
    // Huge, and nothing but Windows itself.
    const SKIP: &[&str] = &[
        "\\component based servicing",
        "\\sidebyside",
        "\\appmodel",
        "\\winevt",
        "\\currentversion\\appx",
    ];
    if SKIP.iter().any(|s| path.ends_with(s)) {
        return;
    }
    for name in key.enum_keys().flatten() {
        let child = format!("{path}\\{}", name.to_lowercase());
        if let Ok(opened) = key.open_subkey(&name) {
            keys(&opened, &child, all);
        }
        all.insert(child);
    }
}

/// Windows and Uproot write here all the time.
fn is_noise(path: &str) -> bool {
    const PARTS: &[&str] = &[
        "\\appdata\\local\\connecteddevicesplatform",
        "\\appdata\\local\\d3dscache",
        "\\appdata\\local\\microsoft\\",
        "\\appdata\\local\\packages\\",
        "\\appdata\\local\\temp\\",
        "\\appdata\\locallow\\intel\\shadercache",
        "\\ntuser.dat",
        "\\config.msi",
        "\\services\\vss\\diag",
        "\\appdata\\roaming\\microsoft\\windows\\recent",
        "\\programdata\\microsoft\\",
        "\\programdata\\packages\\",
        "\\programdata\\uproot",
        "\\programdata\\usoshared",
        "\\classes\\local settings\\",
        "\\services\\bam\\",
        "\\services\\w32time\\",
    ];
    // Uninstall entries, installer records and the like lie below `microsoft`.
    const WATCHED: &[&str] = &[
        "\\uninstall\\",
        "\\app paths\\",
        "\\run",
        "\\installer\\userdata\\",
    ];
    let windows_key = (path.starts_with("hk"))
        && path.contains("software\\")
        && path.split('\\').skip(2).take(2).any(|p| p == "microsoft")
        && !WATCHED.iter().any(|w| path.contains(w));
    windows_key || PARTS.iter().any(|p| path.contains(p))
}

/// The topmost of the new or vanished entries: not everything inside them.
fn difference(a: &Snapshot, b: &Snapshot) -> Vec<String> {
    let only: HashSet<&String> = a.0.difference(&b.0).collect();
    let mut top: Vec<String> = only
        .iter()
        .filter(|p| !is_noise(p))
        .filter(|p| {
            p.rsplit_once('\\')
                .is_none_or(|(up, _)| !only.contains(&up.to_string()))
        })
        .map(|p| p.to_string())
        .collect();
    top.sort();
    top
}

fn compare(before: &Snapshot, after: &Snapshot, entry: &Entry, log: &mut Log) -> (usize, usize) {
    let missed = difference(after, before);
    let lost = difference(before, after);
    log.line(format!(
        "\nleft behind by {} and not found: {}",
        entry.id,
        missed.len()
    ));
    missed.iter().for_each(|p| log.line(format!("  + {p}")));
    log.line(format!("\nwas there before and is gone: {}", lost.len()));
    lost.iter().for_each(|p| log.line(format!("  - {p}")));
    (missed.len(), lost.len())
}

fn self_test() {
    let start = Instant::now();
    let a = Snapshot::take();
    println!("{} entries in {:?}", a.0.len(), start.elapsed());
    let b = Snapshot::take();
    for (sign, list) in [('+', difference(&b, &a)), ('-', difference(&a, &b))] {
        for path in list {
            println!("{sign} {path}");
        }
    }
}
