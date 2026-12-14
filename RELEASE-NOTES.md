First public version.

**Which file do I need?** Almost everyone: `x64-setup.exe`.

| File | For |
| --- | --- |
| `x64-setup.exe` | Windows 10 and 11, the usual choice |
| `x64-portable.zip` | The same, without installation: unpack it and start `Uproot.exe` |
| `arm64-…` | Computers with a Snapdragon or other ARM processor |
| `x86-…` | Old 32-bit Windows 10 only |

Windows may warn that the publisher is unknown, because the files are not signed
yet. `SHA256SUMS.txt` lets you check your download.

**How well is it tested?** The engine removed 13 well-known programs inside Windows
Sandbox, among them Firefox, Steam, Zoom, GIMP and Visual Studio Code. No removal
failed, and every removal could be undone. The x64 setup was tried on a fresh Windows
that lacked WebView2, which it downloaded by itself. Not tried yet:

- the ARM and 32-bit versions on a real computer
- stopping a service while it runs, and creating a restore point

Backups are optional. They are on at first, so that a removal can be undone, and you
can turn them off in step 2 or in the settings.

Please report what goes wrong under *Issues*.
