# Security

Uproot runs with administrator rights and deletes things. These are the rules it
follows, and what it does not protect against.

## Rules

- **Nothing is deleted without being shown first.** The list after the scan is
  complete, and only what is ticked in it is removed.
- **Protected places.** `crates/uproot-core/src/safety.rs` refuses Windows
  folders, the folders of the user profile and registry containers. The check
  runs when the list is made and again right before each deletion, and it also
  looks at where links really lead.
- **Backup first.** Every change is written to a journal before it happens. Keeping
  the backup is optional: when it is turned off, it is deleted after the removal.
  Backups lie in `C:\ProgramData\Uproot`, which only administrators can change.
- **The interface cannot name a path.** It only sends ids of items that the
  engine has found itself.
- **No network.** Uproot has no update check, no statistics and no accounts.

## Known limits

- The official uninstaller of a program runs with the same administrator rights
  as Uproot. If malware has changed an uninstall entry of your user account,
  Uproot starts what that entry says. Use an antivirus program against malware;
  Uproot is not one.
- Names can be misleading. Items marked *Uncertain* may belong to something else,
  which is why they are never ticked in advance.
- A service can be restored from the backup, but starts only after a restart.
- A restore point needs System Protection to be turned on in Windows.

## Reporting a problem

Please do not open a public issue for a vulnerability. Use **Report a
vulnerability** in the *Security* tab of this repository.
