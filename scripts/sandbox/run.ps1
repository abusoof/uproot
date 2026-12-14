# Tries Uproot on real programs inside Windows Sandbox, a throw-away Windows that
# forgets everything when it is closed. It has no network, and of this computer it
# sees only two folders: `in` (read-only) and `out` for the reports.
#
#   ./scripts/sandbox/download.ps1      once, about 1.5 GB
#   ./scripts/build-release.ps1 -Arch x64
#   ./scripts/sandbox/run.ps1

#   ./scripts/sandbox/run.ps1 -Only RARLab.WinRAR, Zoom.Zoom      only some of them

param([string[]] $Only)

$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$sandbox = "$env:WINDIR\System32\WindowsSandbox.exe"
if (-not (Test-Path $sandbox)) { throw 'Windows Sandbox is not ready. Turn it on and restart the computer.' }

$in = Join-Path $root 'target\sandbox\in'
$out = Join-Path $root 'target\sandbox\out'
New-Item -ItemType Directory -Force $in, $out | Out-Null
Get-ChildItem $out | Remove-Item -Recurse -Force

Push-Location $root
try {
    # A fresh Windows lacks the Visual C++ runtime, so it is built in.
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    cargo build --release -p uproot-core --example trial --target x86_64-pc-windows-msvc
    if ($LASTEXITCODE) { throw 'The build failed' }
}
finally {
    $env:RUSTFLAGS = $null
    Pop-Location
}
Copy-Item "$root\target\x86_64-pc-windows-msvc\release\examples\trial.exe", "$PSScriptRoot\inside.ps1" $in
$programs = Get-Content "$PSScriptRoot\programs.json" -Raw | ConvertFrom-Json
$chosen = @($programs | Where-Object { -not $Only -or $_.id -in $Only })
[IO.File]::WriteAllText("$in\programs.json", (ConvertTo-Json $chosen))
Copy-Item (Get-ChildItem "$root\dist\Uproot-*-x64-setup.exe" | Sort-Object LastWriteTime | Select-Object -Last 1).FullName "$in\uproot-setup.exe"

Copy-Item "$root\target\x86_64-pc-windows-msvc\release\uproot.exe" $in

$escape = { param($text) [Security.SecurityElement]::Escape($text) }
$config = @"
<Configuration>
  <Networking>Disable</Networking>
  <ClipboardRedirection>Disable</ClipboardRedirection>
  <PrinterRedirection>Disable</PrinterRedirection>
  <AudioInput>Disable</AudioInput>
  <VideoInput>Disable</VideoInput>
  <MemoryInMB>2048</MemoryInMB>
  <MappedFolders>
    <MappedFolder>
      <HostFolder>$(& $escape $in)</HostFolder>
      <SandboxFolder>C:\trial-in</SandboxFolder>
      <ReadOnly>true</ReadOnly>
    </MappedFolder>
    <MappedFolder>
      <HostFolder>$(& $escape $out)</HostFolder>
      <SandboxFolder>C:\trial-out</SandboxFolder>
      <ReadOnly>false</ReadOnly>
    </MappedFolder>
  </MappedFolders>
  <LogonCommand>
    <Command>powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\trial-in\inside.ps1</Command>
  </LogonCommand>
</Configuration>
"@
$file = Join-Path $root 'target\sandbox\trial.wsb'
[IO.File]::WriteAllText($file, $config)
Start-Process $sandbox "`"$file`""
"Started. The reports appear in $out; summary.txt ends with END."
