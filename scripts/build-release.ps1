# Builds the installer and the portable version for one or more architectures
# and puts them into `dist`. Used both locally and by the release workflow.
#
#   ./scripts/build-release.ps1                 all three architectures
#   ./scripts/build-release.ps1 -Arch x64       only one of them

param(
    [ValidateSet('x64', 'arm64', 'x86')]
    [string[]] $Arch = @('x64', 'arm64', 'x86')
)

$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$dist = Join-Path $root 'dist'
$targets = @{
    x64   = 'x86_64-pc-windows-msvc'
    arm64 = 'aarch64-pc-windows-msvc'
    x86   = 'i686-pc-windows-msvc'
}
$version = [regex]::Match((Get-Content "$root\Cargo.toml" -Raw), '(?m)^version = "([^"]+)"').Groups[1].Value
if (-not $version) { throw 'No version found in Cargo.toml' }

New-Item -ItemType Directory -Force $dist | Out-Null
Push-Location (Join-Path $root 'app')
try {
    foreach ($name in $Arch) {
        $target = $targets[$name]
        rustup target add $target
        if ($LASTEXITCODE) { throw "rustup failed for $name" }
        cargo tauri build --target $target
        if ($LASTEXITCODE) { throw "The build for $name failed" }

        $release = Join-Path $root "target\$target\release"
        $installer = Get-ChildItem "$release\bundle\nsis\*_${version}_*-setup.exe" |
            Sort-Object LastWriteTime | Select-Object -Last 1
        Copy-Item $installer.FullName "$dist\Uproot-$version-$name-setup.exe" -Force

        $stage = Join-Path $release 'portable'
        Remove-Item $stage -Recurse -Force -ErrorAction Ignore
        New-Item -ItemType Directory $stage | Out-Null
        Copy-Item "$release\uproot.exe" "$stage\Uproot.exe"
        Copy-Item "$root\LICENSE", "$root\THIRD-PARTY-NOTICES.md" $stage
        Compress-Archive "$stage\*" "$dist\Uproot-$version-$name-portable.zip" -Force
    }
}
finally {
    Pop-Location
}

# Lets everyone check that a download is complete and unchanged.
$sums = Get-ChildItem $dist -File | Where-Object { $_.Name -like "Uproot-$version-*" } | Sort-Object Name | ForEach-Object {
    "$((Get-FileHash $_.FullName -Algorithm SHA256).Hash.ToLower())  $($_.Name)"
}
[IO.File]::WriteAllLines("$dist\SHA256SUMS.txt", [string[]] $sums)
Get-ChildItem $dist | Select-Object Name, @{ n = 'MB'; e = { [math]::Round($_.Length / 1MB, 1) } } | Format-Table -AutoSize
