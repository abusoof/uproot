//! Shortcuts and icons.

use crate::paths::{from_wide, wide, wide_path};
use anyhow::{bail, Result};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Prepares COM once per thread.
pub fn init_com() {
    thread_local!(static DONE: Cell<bool> = const { Cell::new(false) });
    DONE.with(|done| {
        if !done.replace(true) {
            // Fails harmlessly when the thread already uses another model.
            unsafe {
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            }
        }
    });
}

/// What a `.lnk` file points to. Never searches for moved targets.
pub fn shortcut_target(link: &Path) -> Option<PathBuf> {
    init_com();
    let file = wide_path(link);
    unsafe {
        let shell: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let persist: IPersistFile = shell.cast().ok()?;
        persist.Load(PCWSTR(file.as_ptr()), STGM_READ).ok()?;
        let mut buffer = [0u16; 1024];
        shell
            .GetPath(&mut buffer, std::ptr::null_mut(), SLGP_RAWPATH.0 as u32)
            .ok()?;
        let text = crate::paths::expand_env(&from_wide(&buffer));
        (!text.is_empty()).then(|| text.into())
    }
}

/// Reads the icon of an `.exe`, `.dll` or `.ico` file as PNG.
pub fn icon_png(file: &Path, index: i32, size: i32) -> Result<Vec<u8>> {
    let mut path = [0u16; 260];
    let source = wide_path(file);
    if source.len() > path.len() {
        bail!("path too long");
    }
    path[..source.len()].copy_from_slice(&source);
    let mut icons = [HICON::default()];
    let count =
        unsafe { PrivateExtractIconsW(&path, index, size, size, Some(&mut icons), None, 0) };
    if count == 0 || count == u32::MAX || icons[0].is_invalid() {
        bail!("no icon");
    }
    let pixels = unsafe {
        let pixels = icon_pixels(icons[0]);
        let _ = DestroyIcon(icons[0]);
        pixels?
    };
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, pixels.1, pixels.2);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels.0)?;
    Ok(out)
}

unsafe fn icon_pixels(icon: HICON) -> Result<(Vec<u8>, u32, u32)> {
    let mut info = ICONINFO::default();
    GetIconInfo(icon, &mut info)?;
    let result = (|| {
        if info.hbmColor.is_invalid() {
            bail!("monochrome icon");
        }
        let mut bitmap = BITMAP::default();
        GetObjectW(
            info.hbmColor.into(),
            size_of::<BITMAP>() as i32,
            Some(&mut bitmap as *mut _ as *mut _),
        );
        let (width, height) = (bitmap.bmWidth, bitmap.bmHeight);
        if width <= 0 || height <= 0 || width > 512 || height > 512 {
            bail!("unexpected icon size");
        }
        let read = |source: HBITMAP| -> Result<Vec<u8>> {
            let mut header = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut data = vec![0u8; (width * height * 4) as usize];
            let screen = GetDC(None);
            let lines = GetDIBits(
                screen,
                source,
                0,
                height as u32,
                Some(data.as_mut_ptr() as *mut _),
                &mut header,
                DIB_RGB_COLORS,
            );
            ReleaseDC(None, screen);
            if lines == 0 {
                bail!("cannot read icon");
            }
            Ok(data)
        };
        let mut data = read(info.hbmColor)?;
        // Old icons have no alpha channel: transparency is in the mask.
        if data.chunks_exact(4).all(|p| p[3] == 0) {
            let mask = read(info.hbmMask)?;
            for (pixel, mask) in data.chunks_exact_mut(4).zip(mask.chunks_exact(4)) {
                pixel[3] = if mask[0] == 0 { 255 } else { 0 };
            }
        }
        for pixel in data.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        Ok((data, width as u32, height as u32))
    })();
    let _ = DeleteObject(info.hbmColor.into());
    let _ = DeleteObject(info.hbmMask.into());
    result
}

/// Shows a folder, or a file inside its folder, in File Explorer.
pub fn reveal(path: &Path) -> Result<()> {
    use std::os::windows::process::CommandExt;
    if !path.exists() {
        bail!("not found");
    }
    let mut explorer =
        std::process::Command::new(crate::paths::dirs().windows.join("explorer.exe"));
    if path.is_dir() {
        explorer.arg(path);
    } else {
        explorer.raw_arg(format!("/select,\"{}\"", path.display()));
    }
    explorer.spawn()?;
    Ok(())
}

/// Tells running programs that environment variables or file types changed.
pub fn announce_environment_change() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    let area = wide("Environment");
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            WPARAM(0),
            LPARAM(area.as_ptr() as isize),
            SMTO_ABORTIFHUNG,
            500,
            None,
        );
    }
}
