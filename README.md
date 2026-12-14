<div align="center">

<img src="assets/icon.svg" width="96" alt="">

# Uproot: the Windows uninstaller built in Rust

**Uninstalls Windows programs completely, leftovers included.**

The engine is native Rust that talks to Windows directly. The download is about 2 MB.
The interface speaks English and Arabic.

Free · open source · no ads · no account · no internet connection

[**Download**](../../releases/latest)

<img src="docs/method-en.png" width="820" alt="Step 2 of 4: choosing between Standard, Deep and Eradicate">

</div>

## Four steps

1. **Program.** Find it by name. Uproot also lists hidden programs, Microsoft Store apps, broken entries and program folders that Windows knows nothing about.
2. **Method.** Standard, Deep or Eradicate.
3. **Leftovers.** See every file and registry key that was left behind. Nothing is deleted before you confirm.
4. **Result.** Undo it, or free the disk space for good.

| Method | What it does |
| --- | --- |
| **Standard** | Runs the program's own uninstaller, then finds what certainly belongs to it |
| **Deep** | Also finds settings, caches and registry keys under the program's name |
| **Eradicate** | Ends its processes and services, removes it even if its uninstaller fails, and lists every possible trace |

## Made for everyday annoyances

- **Uninstalled it long ago?** Type its name, and Uproot looks for what is still there.
- **Saved games, documents or bookmarks inside?** Uproot warns you before it starts, leaves what it recognises in place and deletes the rest.
- **The program is still open?** Uproot tells you and closes it, so that the removal does not fail halfway.
- **No idea what a program is for?** Parts that other programs or your hardware need are explained in plain words.

## What it finds

Files and folders, shortcuts, registry keys, startup entries, services, scheduled
tasks, file types, context menu entries, firewall rules, `PATH` entries, Windows
Installer records, crash dumps and more.

## Why you can trust it

- **A backup, if you want one.** Deleted items are kept for 30 days and can be restored with one click. This is optional: choose 7 or 90 days, free the space right away, or turn backups off.
- **Windows is off limits.** Folders and registry keys that Windows needs are refused, whatever the search says.
- **Doubt is shown.** Something that may belong to another program is marked *Uncertain* and never selected in advance.
- **No internet connection.** No statistics, no update check.

No tool can promise to find every trace of every program, because some names give no
hint about whose they are. [SECURITY.md](SECURITY.md) describes the limits openly.

## Which file do I need?

| File | For |
| --- | --- |
| `…-x64-setup.exe` | Windows 10 and 11: the usual choice |
| `…-x64-portable.zip` | The same without installation |
| `…-arm64-…` | Computers with a Snapdragon or other ARM processor |
| `…-x86-…` | Old 32-bit Windows 10 |

Uproot shows its window with Microsoft's WebView2, a part of Windows 10 and 11. If it is
missing, the setup downloads it and needs the internet once.

Windows may say that the publisher is unknown, because the files are not signed yet.
Compare your download with `SHA256SUMS.txt` if you want to be sure.

## Build it yourself

See [CONTRIBUTING.md](CONTRIBUTING.md). Uproot is written in Rust with
[Tauri](https://tauri.app), and released under the [MIT License](LICENSE).
