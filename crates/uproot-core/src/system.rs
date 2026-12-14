//! Administrator rights, permissions, restore points and deferred moves.

use crate::paths::{wide, wide_path};
use anyhow::{bail, Result};
use std::path::Path;
use windows::core::{w, BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL, LUID};
use windows::Win32::Security::Authorization::*;
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Restore::*;
use windows::Win32::System::Threading::*;

fn with_token<T>(access: TOKEN_ACCESS_MASK, f: impl FnOnce(HANDLE) -> T) -> Option<T> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), access, &mut token).ok()?;
        let result = f(token);
        let _ = CloseHandle(token);
        Some(result)
    }
}

pub fn is_elevated() -> bool {
    with_token(TOKEN_QUERY, |token| unsafe {
        let mut elevation = TOKEN_ELEVATION::default();
        let mut len = 0;
        GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elevation as *mut _ as *mut _),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
        .is_ok()
            && elevation.TokenIsElevated != 0
    })
    .unwrap_or(false)
}

/// The signed-in user, if it is not the one this process runs as. That happens
/// when a standard user confirms the prompt with an administrator's password;
/// the programs and settings of the signed-in user are then out of sight.
pub fn other_session_user() -> Option<String> {
    use windows::Win32::System::RemoteDesktop::*;
    let mut buffer = PWSTR::null();
    let mut len = 0;
    let session = unsafe {
        WTSQuerySessionInformationW(
            None,
            WTS_CURRENT_SESSION,
            WTSUserName,
            &mut buffer,
            &mut len,
        )
        .ok()?;
        let name = buffer.to_string().ok();
        WTSFreeMemory(buffer.0 as *mut _);
        name?
    };
    let own = std::env::var("USERNAME").ok()?;
    (!session.is_empty() && !session.eq_ignore_ascii_case(&own)).then_some(session)
}

/// A 32-bit build on 64-bit Windows sees a redirected file system, so it would
/// look in the wrong places. Such a process must not be used for cleaning.
pub fn is_wrong_architecture() -> bool {
    let mut wow = BOOL(0);
    unsafe { IsWow64Process(GetCurrentProcess(), &mut wow).is_ok() && wow.as_bool() }
}

/// Turns on rights that administrators have but that are off by default.
/// They are needed to take over files whose owner locked everyone out.
pub fn enable_privileges() {
    with_token(TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, |token| unsafe {
        for name in [
            w!("SeTakeOwnershipPrivilege"),
            w!("SeRestorePrivilege"),
            w!("SeBackupPrivilege"),
        ] {
            let mut luid = LUID::default();
            if LookupPrivilegeValueW(None, name, &mut luid).is_err() {
                continue;
            }
            let state = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                Privileges: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: SE_PRIVILEGE_ENABLED,
                }],
            };
            let _ = AdjustTokenPrivileges(token, false, Some(&state), 0, None, None);
        }
    });
}

/// Full control for administrators and Windows itself, for nobody else.
const ADMINS_ONLY: &str = "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";
/// Full control for administrators; everyone else has what the parent folder grants.
const OPENED: &str = "O:BAG:BAD:(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)";

fn set_security(name: &[u16], kind: SE_OBJECT_TYPE, sddl: &str) -> Result<()> {
    let inheritance = if sddl.contains("D:P") {
        PROTECTED_DACL_SECURITY_INFORMATION
    } else {
        UNPROTECTED_DACL_SECURITY_INFORMATION
    };
    let sddl = wide(sddl);
    unsafe {
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let result = (|| -> Result<()> {
            let (mut owner, mut defaulted) = (PSID::default(), BOOL(0));
            GetSecurityDescriptorOwner(descriptor, &mut owner, &mut defaulted)?;
            let (mut present, mut dacl) = (BOOL(0), std::ptr::null_mut());
            GetSecurityDescriptorDacl(descriptor, &mut present, &mut dacl, &mut defaulted)?;
            let name = PCWSTR(name.as_ptr());
            // First the owner: only then may the access list be replaced.
            SetNamedSecurityInfoW(
                name,
                kind,
                OWNER_SECURITY_INFORMATION,
                Some(owner),
                None,
                None,
                None,
            )
            .ok()?;
            SetNamedSecurityInfoW(
                name,
                kind,
                DACL_SECURITY_INFORMATION | inheritance,
                None,
                None,
                Some(dacl),
                None,
            )
            .ok()?;
            Ok(())
        })();
        LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}

/// Backups are restored with administrator rights, so no one else may alter them.
pub fn restrict_to_admins(folder: &Path) -> Result<()> {
    set_security(&wide_path(folder), SE_FILE_OBJECT, ADMINS_ONLY)
}

/// Takes ownership of one file or folder that denies access.
pub fn force_access(path: &Path) -> Result<()> {
    set_security(&wide_path(path), SE_FILE_OBJECT, OPENED)
}

/// Moves something when Windows starts next time, before any program can lock it.
pub fn move_after_restart(from: &Path, to: Option<&Path>) -> Result<()> {
    let source = wide_path(from);
    let target = to.map(wide_path);
    let target = target
        .as_ref()
        .map_or(PCWSTR::null(), |t| PCWSTR(t.as_ptr()));
    unsafe { MoveFileExW(PCWSTR(source.as_ptr()), target, MOVEFILE_DELAY_UNTIL_REBOOT)? };
    Ok(())
}

/// Removes the read-only, hidden and system flags that block renaming or deletion.
pub fn clear_attributes(path: &Path) {
    let path = wide_path(path);
    unsafe {
        let _ = SetFileAttributesW(PCWSTR(path.as_ptr()), FILE_ATTRIBUTE_NORMAL);
    }
}

/// Asks Windows for a restore point. Fails when System Protection is off.
pub fn create_restore_point(description: &str) -> Result<()> {
    crate::shell::init_com();
    let mut info = RESTOREPOINTINFOW {
        dwEventType: BEGIN_SYSTEM_CHANGE,
        dwRestorePtType: APPLICATION_UNINSTALL,
        llSequenceNumber: 0,
        ..Default::default()
    };
    let mut text = info.szDescription;
    for (slot, unit) in text.iter_mut().zip(description.encode_utf16().take(63)) {
        *slot = unit;
    }
    info.szDescription = text;
    let mut status = STATEMGRSTATUS::default();
    unsafe {
        if !SRSetRestorePointW(&info, &mut status).as_bool() {
            let code = status.nStatus;
            bail!("{}", std::io::Error::from_raw_os_error(code.0 as i32));
        }
        info.dwEventType = END_SYSTEM_CHANGE;
        info.llSequenceNumber = status.llSequenceNumber;
        let _ = SRSetRestorePointW(&info, &mut status);
    }
    Ok(())
}
