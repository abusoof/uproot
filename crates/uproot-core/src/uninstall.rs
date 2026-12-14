//! Runs a program's own uninstaller and waits until it is really done.

use crate::fingerprint::Fingerprint;
use crate::model::Mode;
use crate::paths::{split_command, system32, wide, wide_path};
use crate::{appx, registry};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

#[derive(Debug, PartialEq, Eq)]
pub struct Command {
    pub exe: PathBuf,
    pub args: String,
    /// Runs without asking the user anything.
    pub quiet: bool,
}

/// Chooses the command line that uninstalls the program.
pub fn command_for(print: &Fingerprint, mode: Mode) -> Option<Command> {
    let program = &print.program;
    let want_quiet = mode == Mode::Eradicate;
    if let Some(code) = program
        .product_code
        .as_deref()
        .filter(|c| registry::is_guid(c))
    {
        // Entries often say `/I`, which would offer a repair instead.
        let quiet = if want_quiet { " /qn" } else { "" };
        return Some(Command {
            exe: system32("msiexec.exe"),
            args: format!("/X{code}{quiet} /norestart"),
            quiet: want_quiet,
        });
    }
    if want_quiet {
        if let Some((exe, args)) = split_command(&program.quiet_uninstall_string) {
            return Some(Command {
                exe: resolve(exe)?,
                args,
                quiet: true,
            });
        }
    }
    let (exe, mut args) = split_command(&program.uninstall_string)?;
    let exe = resolve(exe)?;
    let mut quiet = false;
    if let Some(silent) = silent_switch(&exe, &args).filter(|_| want_quiet) {
        args = format!("{args} {silent}").trim().to_string();
        quiet = true;
    }
    Some(Command { exe, args, quiet })
}

/// Bare names such as `rundll32.exe` are only taken from Windows itself.
fn resolve(exe: PathBuf) -> Option<PathBuf> {
    if exe.is_absolute() {
        return exe.is_file().then_some(exe);
    }
    let name = exe.to_string_lossy().into_owned();
    if name.contains(['\\', '/']) {
        return None;
    }
    [name.clone(), format!("{name}.exe")]
        .iter()
        .map(|n| system32(n))
        .find(|p| p.is_file())
}

/// What makes the uninstaller do its work without asking, if its maker is one
/// of the usual ones.
fn silent_switch(exe: &Path, args: &str) -> Option<&'static str> {
    let name = |p: Option<&std::ffi::OsStr>| p.unwrap_or_default().to_string_lossy().to_lowercase();
    if is_inno_setup(exe) {
        Some("/VERYSILENT /SUPPRESSMSGBOXES /NORESTART")
    } else if is_nsis(exe) {
        Some("/S")
    } else if name(exe.file_name()) == "setup.exe" && args.contains("--uninstall") {
        // Chrome, Brave and the other browsers made from Chromium.
        Some("--force-uninstall")
    } else if name(exe.file_name()) == "uninstall.exe"
        && name(exe.parent().and_then(Path::file_name)) == "winrar"
    {
        Some("/S")
    } else {
        None
    }
}

/// The Nullsoft installer names itself in the description inside the program.
fn is_nsis(exe: &Path) -> bool {
    use std::io::Read;
    const MARK: &[u8] = b"Nullsoft.NSIS.exehead";
    let mut start = Vec::new();
    std::fs::File::open(exe)
        .and_then(|file| file.take(3 << 20).read_to_end(&mut start))
        .is_ok_and(|_| start.windows(MARK.len()).any(|part| part == MARK))
}

fn is_inno_setup(exe: &Path) -> bool {
    let name = exe
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    let digits = name
        .strip_prefix("unins")
        .and_then(|rest| rest.strip_suffix(".exe"));
    digits.is_some_and(|d| d.len() == 3 && d.chars().all(|c| c.is_ascii_digit()))
        && exe.with_extension("dat").is_file()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The program is gone.
    Removed,
    /// The uninstaller ended but the program is still there.
    StillInstalled,
    /// There was no usable uninstaller.
    NoUninstaller,
    /// Windows is installing or removing something else, and does only one at a time.
    WindowsBusy,
}

/// What the exit code of `msiexec` says about a program that is still there.
fn msi_outcome(code: u32) -> Outcome {
    match code {
        1618 => Outcome::WindowsBusy,
        // Unknown to Windows Installer, or its installation package is gone:
        // trying again would fail in the same way for ever.
        1605 | 1612 | 1614 | 1619 | 1620 | 1635 => Outcome::NoUninstaller,
        _ => Outcome::StillInstalled,
    }
}

/// Runs the official uninstaller. `skip` ends the waiting, not the uninstaller.
pub fn run_official(print: &Fingerprint, mode: Mode, skip: &AtomicBool) -> Result<Outcome> {
    if let Some(name) = &print.program.package_full_name {
        appx::remove(name)?;
        return Ok(settle(print, skip));
    }
    let Some(command) = command_for(print, mode) else {
        return Ok(Outcome::NoUninstaller);
    };
    let code = start_and_wait(&command, print, skip)?;
    let msi = code.filter(|_| command.exe == system32("msiexec.exe"));
    if let Some(Outcome::WindowsBusy) = msi.map(msi_outcome) {
        return Ok(Outcome::WindowsBusy);
    }
    Ok(match (settle(print, skip), msi) {
        (Outcome::StillInstalled, Some(code)) => msi_outcome(code),
        (outcome, _) => outcome,
    })
}

/// Uninstallers remove their last files after the visible part has ended.
fn settle(print: &Fingerprint, skip: &AtomicBool) -> Outcome {
    let deadline = Instant::now() + Duration::from_secs(5);
    while print.still_installed() {
        if Instant::now() > deadline || skip.load(Ordering::Relaxed) {
            return Outcome::StillInstalled;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Outcome::Removed
}

struct Owned(HANDLE);

impl Drop for Owned {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Many uninstallers copy themselves to a temporary folder, start the copy and
/// end at once. A job object keeps track of the whole family of processes.
/// Returns the exit code of the first one, if it has ended.
fn start_and_wait(
    command: &Command,
    print: &Fingerprint,
    skip: &AtomicBool,
) -> Result<Option<u32>> {
    let exe = wide_path(&command.exe);
    let folder = command.exe.parent().map(wide_path);
    let folder = folder
        .as_ref()
        .map_or(PCWSTR::null(), |f| PCWSTR(f.as_ptr()));
    let extension = command
        .exe
        .extension()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if extension != "exe" && extension != "com" {
        // Batch files and the like need their interpreter; let the shell choose it.
        return start_through_shell(command, print, skip, false);
    }
    unsafe {
        let job = Owned(CreateJobObjectW(None, PCWSTR::null())?);
        let mut line = wide(&format!("\"{}\" {}", command.exe.display(), command.args));
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut info = PROCESS_INFORMATION::default();
        let started = CreateProcessW(
            PCWSTR(exe.as_ptr()),
            Some(PWSTR(line.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_SUSPENDED,
            None,
            folder,
            &startup,
            &mut info,
        );
        if let Err(e) = started {
            if e.code() == ERROR_ELEVATION_REQUIRED.to_hresult() {
                return start_through_shell(command, print, skip, true);
            }
            return Err(e.into());
        }
        let process = Owned(info.hProcess);
        let thread = Owned(info.hThread);
        let in_job = AssignProcessToJobObject(job.0, process.0).is_ok();
        ResumeThread(thread.0);

        wait_for(print, skip, limit(command), || {
            if !in_job {
                return WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT;
            }
            let mut counts = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
            QueryInformationJobObject(
                Some(job.0),
                JobObjectBasicAccountingInformation,
                &mut counts as *mut _ as *mut _,
                size_of_val(&counts) as u32,
                None,
            )
            .is_ok()
                && counts.ActiveProcesses > 0
        });
        Ok(exit_code(&process))
    }
}

fn exit_code(process: &Owned) -> Option<u32> {
    let mut code = 0;
    unsafe {
        let ended = WaitForSingleObject(process.0, 0) == WAIT_OBJECT_0;
        (ended && GetExitCodeProcess(process.0, &mut code).is_ok()).then_some(code)
    }
}

fn start_through_shell(
    command: &Command,
    print: &Fingerprint,
    skip: &AtomicBool,
    elevate: bool,
) -> Result<Option<u32>> {
    crate::shell::init_com();
    let exe = wide_path(&command.exe);
    let args = wide(&command.args);
    unsafe {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS,
            lpVerb: if elevate { w!("runas") } else { w!("open") },
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: PCWSTR(args.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut info)?;
        // A copy: the structure is packed on 32-bit Windows.
        let handle = info.hProcess;
        if handle.is_invalid() {
            bail!("the uninstaller did not start");
        }
        let process = Owned(handle);
        wait_for(print, skip, limit(command), || {
            WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT
        });
        Ok(exit_code(&process))
    }
}

/// A silent uninstaller that hangs shows nothing, so it must not be waited for
/// without end. One with a window is the user's to finish.
fn limit(command: &Command) -> Duration {
    Duration::from_secs(if command.quiet { 5 * 60 } else { 24 * 60 * 60 })
}

/// Waits while `running`. Some uninstallers open a web page at the end, which
/// would keep the job busy for hours, so a vanished program ends it as well.
fn wait_for(print: &Fingerprint, skip: &AtomicBool, limit: Duration, running: impl Fn() -> bool) {
    const GRACE: Duration = Duration::from_secs(10);
    let start = Instant::now();
    let mut gone_since: Option<Instant> = None;
    while running() && !skip.load(Ordering::Relaxed) && start.elapsed() < limit {
        std::thread::sleep(Duration::from_millis(300));
        if print.still_installed() {
            gone_since = None;
        } else if gone_since.get_or_insert_with(Instant::now).elapsed() > GRACE {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::tests::program;

    #[test]
    fn msi_entries_are_uninstalled_not_repaired() {
        let mut p = program("hklm:x", "Foo", "", None);
        p.uninstall_string = "MsiExec.exe /I{90160000-008C-0000-0000-0000000FF1CE}".into();
        p.product_code = Some("{90160000-008C-0000-0000-0000000FF1CE}".into());
        let print = Fingerprint::capture(&p, &[]);
        let normal = command_for(&print, Mode::Standard).unwrap();
        assert_eq!(
            normal.args,
            "/X{90160000-008C-0000-0000-0000000FF1CE} /norestart"
        );
        assert!(!normal.quiet);
        assert!(command_for(&print, Mode::Eradicate)
            .unwrap()
            .args
            .contains("/qn"));
    }

    #[test]
    fn known_uninstallers_are_told_to_be_silent() {
        let folder = crate::paths::dirs()
            .temp
            .join(format!("uproot-silent-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let file = |name: &str, content: &str| {
            let path = folder.join(name);
            std::fs::write(&path, content).unwrap();
            path
        };
        let nsis = file("remove.exe", "MZ <name=\"Nullsoft.NSIS.exehead\"/>");
        let chromium = file("setup.exe", "MZ");
        let other = file("other.exe", "MZ");
        let switch = |exe: &Path, args| silent_switch(exe, args);
        assert_eq!(switch(&nsis, ""), Some("/S"));
        assert_eq!(
            switch(&chromium, "--uninstall --system-level"),
            Some("--force-uninstall")
        );
        // An unknown switch could be taken for anything.
        assert_eq!(switch(&chromium, "/remove"), None);
        assert_eq!(switch(&other, ""), None);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn windows_installer_codes_are_told_apart() {
        assert_eq!(msi_outcome(1618), Outcome::WindowsBusy);
        assert_eq!(msi_outcome(1612), Outcome::NoUninstaller);
        // Cancelled by the user.
        assert_eq!(msi_outcome(1602), Outcome::StillInstalled);
    }

    #[test]
    fn unknown_commands_are_not_searched_for() {
        for command in ["no-such-tool.exe /x", "..\\evil.exe", "D:\\missing\\un.exe"] {
            let mut p = program("hklm:x", "Foo", "", None);
            p.uninstall_string = command.into();
            let print = Fingerprint::capture(&p, &[]);
            assert_eq!(command_for(&print, Mode::Standard), None, "{command}");
        }
    }
}
