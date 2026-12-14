//! What the interface may ask for.
//!
//! The interface never sends paths or registry keys, only ids of things the
//! engine itself has found. So even a flaw in the interface cannot make this
//! process, which has administrator rights, delete something arbitrary.

use crate::settings::Settings;
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use tauri::{AppHandle, Emitter, State};
use uproot_core::fingerprint::Fingerprint;
use uproot_core::model::*;
use uproot_core::remove::Options;
use uproot_core::uninstall::Outcome;
use uproot_core::{
    appx, backup, inventory, paths, personal, process, remove, safety, scan, services, shell,
    system, uninstall,
};

#[derive(Default)]
pub struct AppState {
    programs: Mutex<Vec<Program>>,
    session: Mutex<Option<Session>>,
    /// Only one removal or restoration at a time.
    busy: Mutex<()>,
    skip: AtomicBool,
}

struct Session {
    print: Fingerprint,
    mode: Mode,
    leftovers: Vec<Leftover>,
}

type Reply<T> = Result<T, String>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

fn busy(state: &AppState) -> Reply<MutexGuard<'_, ()>> {
    match state.busy.try_lock() {
        Ok(guard) => Ok(guard),
        Err(std::sync::TryLockError::Poisoned(e)) => Ok(e.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => Err("busy".into()),
    }
}

fn find(state: &AppState, id: &str) -> Reply<Program> {
    lock(&state.programs)
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| "not found".into())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    version: &'static str,
    elevated: bool,
    wrong_architecture: bool,
    other_user: Option<String>,
}

#[tauri::command]
pub fn info() -> Info {
    Info {
        version: env!("CARGO_PKG_VERSION"),
        elevated: system::is_elevated(),
        wrong_architecture: system::is_wrong_architecture(),
        other_user: system::other_session_user(),
    }
}

#[tauri::command(async)]
pub fn load(state: State<AppState>) -> Vec<Program> {
    let programs = inventory::list();
    *lock(&state.programs) = programs.clone();
    programs
}

#[tauri::command(async)]
pub fn icon(state: State<AppState>, id: String) -> Option<String> {
    let program = find(&state, &id).ok()?;
    let png = inventory::icon(&program)?;
    Some(format!("data:image/png;base64,{}", STANDARD.encode(png)))
}

/// Real size on disk, for programs that did not tell Windows theirs.
#[tauri::command(async)]
pub fn measure(state: State<AppState>, id: String) -> Option<u64> {
    let folder = find(&state, &id).ok()?.install_location?;
    let size = paths::size_of(&folder);
    (size > 0).then_some(size)
}

#[tauri::command(async)]
pub fn open_location(state: State<AppState>, id: String) -> Reply<()> {
    let folder = find(&state, &id)?.install_location.ok_or("not found")?;
    if !folder.is_dir() {
        return Err("not found".into());
    }
    shell::reveal(&folder).map_err(|e| e.to_string())
}

/// What the user should know before the removal starts.
#[derive(Serialize)]
pub struct Check {
    running: bool,
    /// Saved games or documents among the files of the program, which its own
    /// uninstaller may delete without asking.
    personal: Option<String>,
}

fn own_folder(program: &Program) -> Vec<PathBuf> {
    program
        .install_location
        .iter()
        .filter(|f| safety::check_path(f).is_ok())
        .cloned()
        .collect()
}

fn personal_files(program: &Program) -> Option<PathBuf> {
    // Windows deletes the data of a Store app together with the app.
    let data = program
        .package_family
        .as_deref()
        .and_then(appx::data_folder);
    own_folder(program)
        .iter()
        .find_map(|f| personal::find(f, true))
        .or_else(|| personal::find(&data?, false))
}

#[tauri::command(async)]
pub fn check(state: State<AppState>, id: String) -> Reply<Check> {
    let program = find(&state, &id)?;
    Ok(Check {
        running: !process::running_in(&own_folder(&program)).is_empty(),
        personal: personal_files(&program).map(|p| p.to_string_lossy().into_owned()),
    })
}

/// Closes the program like a click on its X. `true` when it has ended.
#[tauri::command(async)]
pub fn close_program(state: State<AppState>, id: String) -> Reply<bool> {
    Ok(process::ask_to_close(&own_folder(&find(&state, &id)?)))
}

#[tauri::command(async)]
pub fn show_personal(state: State<AppState>, id: String) -> Reply<()> {
    let path = personal_files(&find(&state, &id)?).ok_or("not found")?;
    shell::reveal(&path).map_err(|e| e.to_string())
}

/// Prepares the search for what a program left that was uninstalled before.
/// `false` if the name is unsuitable or belongs to something still installed.
#[tauri::command(async)]
pub fn begin_removed(state: State<AppState>, name: String) -> Reply<bool> {
    let _busy = busy(&state)?;
    let print = Fingerprint::of_removed(&name, &lock(&state.programs));
    let found = print.is_some();
    *lock(&state.session) = print.map(|print| Session {
        print,
        mode: Mode::Deep,
        leftovers: Vec::new(),
    });
    Ok(found)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Begun {
    /// `removed`, `stillInstalled`, `noUninstaller` or `windowsBusy`.
    outcome: &'static str,
    /// What went wrong on the way, if the removal goes on regardless.
    warnings: Vec<String>,
}

/// Runs the official uninstaller; in the strongest mode also clears the way.
#[tauri::command(async)]
pub fn begin(app: AppHandle, state: State<AppState>, id: String, mode: Mode) -> Reply<Begun> {
    let _busy = busy(&state)?;
    let program = find(&state, &id)?;
    if program.guard == Guard::Blocked {
        return Err("this program is part of Windows".into());
    }
    let print = {
        let programs = lock(&state.programs);
        Fingerprint::capture(&program, &programs)
    };
    *lock(&state.session) = None;
    state.skip.store(false, Ordering::Relaxed);
    let phase = |name: &str| {
        let _ = app.emit("phase", name);
    };
    let mut warnings = Vec::new();
    let force = mode == Mode::Eradicate;

    let outcome = if !print.still_installed() {
        // Uninstalled before, but badly: go straight to the leftovers.
        Outcome::Removed
    } else {
        if Settings::load().restore_point && system::is_elevated() {
            phase("restorePoint");
            if system::create_restore_point(&format!("Uproot: {}", program.name)).is_err() {
                warnings.push("restorePoint".to_string());
            }
        }
        if force {
            phase("processes");
            process::end_processes_in(&print.folders);
        }
        phase("uninstaller");
        let result = uninstall::run_official(&print, mode, &state.skip);
        if force {
            phase("services");
            let folders = print.folder_keys();
            for service in services::list() {
                if folders.iter().any(|f| paths::within(&service.image, f)) {
                    let _ = services::stop(&service.name);
                }
            }
            process::end_processes_in(&print.folders);
        }
        match result {
            Ok(outcome) => outcome,
            // Force does not depend on the program's own uninstaller.
            Err(e) if force && program.kind != ProgramKind::Store => {
                warnings.push(format!("{e:#}"));
                Outcome::StillInstalled
            }
            Err(e) => return Err(format!("{e:#}")),
        }
    };
    *lock(&state.session) = Some(Session {
        print,
        mode,
        leftovers: Vec::new(),
    });
    Ok(Begun {
        outcome: match outcome {
            Outcome::Removed => "removed",
            Outcome::StillInstalled => "stillInstalled",
            Outcome::NoUninstaller => "noUninstaller",
            Outcome::WindowsBusy => "windowsBusy",
        },
        warnings,
    })
}

/// Stops waiting for an uninstaller, for example one that opened a web page.
#[tauri::command]
pub fn skip_wait(state: State<AppState>) {
    state.skip.store(true, Ordering::Relaxed);
}

#[tauri::command(async)]
pub fn scan(state: State<AppState>) -> Reply<Vec<Leftover>> {
    let _busy = busy(&state)?;
    let (print, mode) = {
        let session = lock(&state.session);
        let session = session.as_ref().ok_or("not found")?;
        (session.print.clone(), session.mode)
    };
    // A working program has no leftovers. Only force may take it apart, and
    // never a Store app, whose files Windows itself looks after.
    let store = print.program.kind == ProgramKind::Store;
    if (mode != Mode::Eradicate || store) && print.still_installed() {
        return Err("still installed".into());
    }
    // With nothing but a name, uncertain finds are shown as well.
    let wide = if print.by_name { Mode::Eradicate } else { mode };
    let found = scan::scan(&print, wide);
    if let Some(session) = lock(&state.session).as_mut() {
        session.leftovers = found.clone();
    }
    Ok(found)
}

#[tauri::command(async)]
pub fn reveal_leftover(state: State<AppState>, id: u32) -> Reply<()> {
    let target = lock(&state.session)
        .as_ref()
        .and_then(|s| s.leftovers.iter().find(|l| l.id == id))
        .map(|l| l.target.clone());
    match target {
        // Through the parent: opening a program file would start it.
        Some(Target::Path { path, is_dir }) => {
            let folder = if is_dir {
                Some(path.as_path())
            } else {
                path.parent()
            };
            shell::reveal(folder.ok_or("not found")?).map_err(|e| e.to_string())
        }
        _ => Err("not found".into()),
    }
}

#[derive(Serialize, Clone)]
struct Progress {
    done: usize,
    total: usize,
}

#[tauri::command(async)]
pub fn clean(
    app: AppHandle,
    state: State<AppState>,
    ids: Vec<u32>,
    keep_personal: bool,
) -> Reply<RemovalReport> {
    let _busy = busy(&state)?;
    let (print, mode, items) = {
        let mut session = lock(&state.session);
        let session = session.as_mut().ok_or("not found")?;
        // Each list can be used once: afterwards it no longer describes the disk.
        let items: Vec<Leftover> = std::mem::take(&mut session.leftovers)
            .into_iter()
            .filter(|l| ids.contains(&l.id))
            .collect();
        (session.print.clone(), session.mode, items)
    };
    let options = Options {
        mode,
        permanent: !Settings::load().keep_backups,
        keep_personal,
    };
    remove::remove(&print, &items, options, |done, total| {
        let _ = app.emit("progress", Progress { done, total });
    })
    .map_err(|e| format!("{e:#}"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Backups {
    items: Vec<backup::Manifest>,
    size_bytes: u64,
}

#[tauri::command(async)]
pub fn backups() -> Backups {
    Backups {
        items: backup::list(),
        size_bytes: backup::total_size(),
    }
}

#[tauri::command(async)]
pub fn restore_backup(state: State<AppState>, id: String) -> Reply<Vec<Failure>> {
    let _busy = busy(&state)?;
    system::enable_privileges();
    backup::restore(&id).map_err(|e| format!("{e:#}"))
}

#[tauri::command(async)]
pub fn delete_backup(state: State<AppState>, id: String) -> Reply<()> {
    let _busy = busy(&state)?;
    system::enable_privileges();
    backup::delete(&id).map_err(|e| format!("{e:#}"))
}

#[tauri::command(async)]
pub fn get_settings() -> Settings {
    Settings::load()
}

#[tauri::command(async)]
pub fn set_settings(settings: Settings) -> Reply<()> {
    settings.save()
}
