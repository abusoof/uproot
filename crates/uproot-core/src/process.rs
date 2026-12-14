//! Running processes: which belong to a program, and which hold its files.

use crate::paths::{dirs, from_wide, norm, wide_path, within};
use std::path::{Path, PathBuf};
use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_MORE_DATA, HWND, LPARAM, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::RestartManager::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_CLOSE,
};

fn image_path(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = vec![0u16; 32768];
        let mut len = buffer.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        ok.ok()?;
        Some(norm(from_wide(&buffer[..len as usize])))
    }
}

/// Uproot and everything Windows runs from its own folder are off limits.
fn may_end(pid: u32, image: &str) -> bool {
    pid > 4 && pid != std::process::id() && !within(image, &norm(&dirs().windows))
}

fn all_pids() -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            out.push(entry.th32ProcessID);
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    out
}

fn end(pid: u32) -> bool {
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) else {
            return false;
        };
        let ok = TerminateProcess(handle, 1).is_ok();
        if ok {
            WaitForSingleObject(handle, 3000);
        }
        let _ = CloseHandle(handle);
        ok
    }
}

/// The processes that were started from one of the folders.
pub fn running_in(folders: &[PathBuf]) -> Vec<u32> {
    let folders: Vec<String> = folders
        .iter()
        // Never act on a folder that would be refused for deletion.
        .filter(|f| crate::safety::check_path(f).is_ok())
        .map(norm)
        .collect();
    if folders.is_empty() {
        return Vec::new();
    }
    all_pids()
        .into_iter()
        .filter(|&pid| {
            image_path(pid).is_some_and(|image| {
                may_end(pid, &image) && folders.iter().any(|f| within(&image, f))
            })
        })
        .collect()
}

/// Closes a program the way a click on its X does, so that it can still ask to
/// save. `true` when nothing of it runs any more after a short wait.
pub fn ask_to_close(folders: &[PathBuf]) -> bool {
    unsafe extern "system" fn close(window: HWND, pids: LPARAM) -> BOOL {
        unsafe {
            let pids = &*(pids.0 as *const Vec<u32>);
            let mut pid = 0;
            GetWindowThreadProcessId(window, Some(&mut pid));
            if pids.contains(&pid) && IsWindowVisible(window).as_bool() {
                let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        true.into()
    }
    let pids = running_in(folders);
    unsafe {
        let _ = EnumWindows(Some(close), LPARAM(&pids as *const Vec<u32> as isize));
    }
    for _ in 0..20 {
        if running_in(folders).is_empty() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    false
}

/// Ends every process started from one of the folders. Returns how many.
pub fn end_processes_in(folders: &[PathBuf]) -> usize {
    let mut ended = 0;
    // A watchdog may start its partner again, so look more than once.
    for _ in 0..3 {
        let victims = running_in(folders);
        if victims.is_empty() {
            break;
        }
        ended += victims.into_iter().filter(|&pid| end(pid)).count();
    }
    ended
}

/// Ends the processes that keep a file open, as far as that is safe.
pub fn release_file(file: &Path) -> usize {
    let name = wide_path(file);
    let mut pids = Vec::new();
    unsafe {
        let mut session = 0u32;
        let mut key = [0u16; CCH_RM_SESSION_KEY as usize + 1];
        if RmStartSession(&mut session, None, PWSTR(key.as_mut_ptr())).is_err() {
            return 0;
        }
        let names = [PCWSTR(name.as_ptr())];
        if RmRegisterResources(session, Some(&names), None, None).is_ok() {
            let mut capacity = 16usize;
            for _ in 0..4 {
                let mut list = vec![RM_PROCESS_INFO::default(); capacity];
                let (mut needed, mut count, mut reason) = (0u32, capacity as u32, 0u32);
                let result = RmGetList(
                    session,
                    &mut needed,
                    &mut count,
                    Some(list.as_mut_ptr()),
                    &mut reason,
                );
                if result == ERROR_MORE_DATA {
                    capacity = needed as usize + 4;
                    continue;
                }
                if result.is_ok() {
                    pids = list[..count as usize]
                        .iter()
                        .filter(|p| p.ApplicationType != RmCritical)
                        .map(|p| p.Process.dwProcessId)
                        .collect();
                }
                break;
            }
        }
        let _ = RmEndSession(session);
    }
    pids.into_iter()
        .filter(|&pid| image_path(pid).is_some_and(|image| may_end(pid, &image)) && end(pid))
        .count()
}
