//! Windows services and scheduled tasks.

use crate::model::{Hive, RegLocation};
use crate::paths::{dirs, mentioned_path, system32, wide};
use crate::registry;
use anyhow::{bail, Context, Result};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::core::PCWSTR;
use windows::Win32::Foundation::ERROR_SERVICE_MARKED_FOR_DELETE;
use windows::Win32::System::Services::*;
use winreg::enums::{KEY_READ, KEY_WOW64_64KEY};

pub const SERVICES: &str = "SYSTEM\\CurrentControlSet\\Services";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct ServiceInfo {
    pub name: String,
    pub display_name: String,
    /// In the form of [`crate::paths::norm`].
    pub image: String,
}

/// Every service and driver that has a program file.
pub fn list() -> Vec<ServiceInfo> {
    let Ok(root) = registry::open(&RegLocation::new(Hive::Hklm, SERVICES)) else {
        return Vec::new();
    };
    root.enum_keys()
        .flatten()
        .filter_map(|name| {
            let key = root
                .open_subkey_with_flags(&name, KEY_READ | KEY_WOW64_64KEY)
                .ok()?;
            Some(ServiceInfo {
                image: mentioned_path(&registry::text(&key, "ImagePath"))?,
                display_name: registry::text(&key, "DisplayName"),
                name,
            })
        })
        .collect()
}

/// Closes a service handle when it goes out of scope.
struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseServiceHandle(self.0);
        }
    }
}

fn open(name: &str, access: u32) -> Result<(Handle, Handle)> {
    let wide_name = wide(name);
    unsafe {
        let manager = Handle(OpenSCManagerW(None, None, SC_MANAGER_CONNECT)?);
        let service = Handle(OpenServiceW(manager.0, PCWSTR(wide_name.as_ptr()), access)?);
        Ok((manager, service))
    }
}

/// Asks a service to stop and waits a few seconds for it.
pub fn stop(name: &str) -> Result<()> {
    let (_manager, service) = open(name, SERVICE_STOP | SERVICE_QUERY_STATUS)?;
    let mut status = SERVICE_STATUS::default();
    unsafe {
        QueryServiceStatus(service.0, &mut status)?;
        if status.dwCurrentState == SERVICE_STOPPED {
            return Ok(());
        }
        let _ = ControlService(service.0, SERVICE_CONTROL_STOP, &mut status);
        let deadline = Instant::now() + Duration::from_secs(8);
        while Instant::now() < deadline {
            QueryServiceStatus(service.0, &mut status)?;
            if status.dwCurrentState == SERVICE_STOPPED {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    bail!("the service did not stop in time")
}

/// Deletes a service. `true` when Windows completes that at the next restart.
pub fn delete(name: &str) -> Result<bool> {
    const DELETE: u32 = 0x0001_0000;
    let stopped = stop(name).is_ok();
    let (_manager, service) = open(name, DELETE)?;
    match unsafe { DeleteService(service.0) } {
        Ok(()) => Ok(!stopped),
        Err(e) if e.code() == ERROR_SERVICE_MARKED_FOR_DELETE.to_hresult() => Ok(true),
        Err(e) => Err(e.into()),
    }
}

pub struct TaskInfo {
    /// Full name such as `\Vendor\Updater`.
    pub name: String,
    pub file: PathBuf,
    /// Programs it runs, in the form of [`crate::paths::norm`].
    pub commands: Vec<String>,
}

fn read_text(file: &Path) -> Option<String> {
    let bytes = std::fs::read(file).ok()?;
    if let [0xFF, 0xFE, rest @ ..] = bytes.as_slice() {
        let units: Vec<u16> = rest
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Values of `<tag>...</tag>`; task files are written by Windows in this plain form.
fn elements<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    xml.split(open.as_str())
        .skip(1)
        .filter_map(|rest| rest.split_once(close.as_str()).map(|(value, _)| value))
        .collect()
}

/// Scheduled tasks outside `\Microsoft`. Reading them needs administrator rights.
pub fn list_tasks() -> Vec<TaskInfo> {
    let root = dirs().windows.join("System32\\Tasks");
    let mut out = Vec::new();
    let mut stack = vec![(root, String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let name = format!("{prefix}\\{}", entry.file_name().to_string_lossy());
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                if !name.eq_ignore_ascii_case("\\Microsoft") {
                    stack.push((entry.path(), name));
                }
            } else if let Some(xml) = read_text(&entry.path()) {
                let commands = elements(&xml, "Command")
                    .into_iter()
                    .chain(elements(&xml, "Arguments"))
                    .filter_map(|c| {
                        mentioned_path(&c.replace("&quot;", "\"").replace("&amp;", "&"))
                    })
                    .collect();
                out.push(TaskInfo {
                    name,
                    file: entry.path(),
                    commands,
                });
            }
        }
    }
    out
}

fn schtasks(args: &[&str]) -> Result<()> {
    let output = Command::new(system32("schtasks.exe"))
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("cannot start schtasks")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(())
}

pub fn delete_task(name: &str) -> Result<()> {
    if name.to_lowercase().starts_with("\\microsoft\\") {
        bail!("this task belongs to Windows");
    }
    schtasks(&["/Delete", "/TN", name, "/F"])
}

pub fn create_task(name: &str, xml: &Path) -> Result<()> {
    schtasks(&["/Create", "/TN", name, "/XML", &xml.to_string_lossy()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_commands_from_task_xml() {
        let xml = "<Exec><Command>C:\\A\\a.exe</Command></Exec><Exec><Command>b</Command></Exec>";
        assert_eq!(elements(xml, "Command"), vec!["C:\\A\\a.exe", "b"]);
        assert!(elements(xml, "Arguments").is_empty());
    }

    #[test]
    fn lists_services_of_this_computer() {
        assert!(list().iter().any(|s| s.image.ends_with("svchost.exe")));
    }
}
