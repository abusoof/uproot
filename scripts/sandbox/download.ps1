# Downloads the installers of the programs in programs.json from their makers.
# winget checks each file against its known SHA-256. Nothing is installed.

$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$target = Join-Path $root 'target\sandbox\in\installers'
$programs = Get-Content "$PSScriptRoot\programs.json" -Raw | ConvertFrom-Json
foreach ($program in $programs) {
    $folder = Join-Path $target $program.id
    if (Get-ChildItem $folder -Include *.exe, *.msi -Recurse -ErrorAction Ignore) {
        "$($program.id): already there"
        continue
    }
    New-Item -ItemType Directory -Force $folder | Out-Null
    $arguments = 'download', '--id', $program.id, '--exact', '--source', 'winget', '--download-directory', $folder,
        '--skip-dependencies', '--disable-interactivity'
    # Steam exists only as a 32-bit installer.
    if ($program.id -ne 'Valve.Steam') { $arguments += '--architecture', 'x64' }
    winget @arguments | Out-Null
    "$($program.id): $(if ($LASTEXITCODE) { "FAILED with $LASTEXITCODE" } else { 'downloaded and verified' })"
}
