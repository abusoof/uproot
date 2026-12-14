# Runs inside Windows Sandbox, started by run.ps1.
if ($env:USERNAME -ne 'WDAGUtilityAccount') { throw 'Only for Windows Sandbox' }
$out = 'C:\trial-out'

# First the app itself, on a Windows that has never seen it.
$setup = Start-Process C:\trial-in\uproot-setup.exe '/S' -PassThru
$setup.WaitForExit(120000) | Out-Null
$exe = "$env:ProgramFiles\Uproot\uproot.exe"
$report = @("setup: exit code $($setup.ExitCode), installed: $(Test-Path $exe)")
$webview = Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -ErrorAction Ignore
$report += "WebView2: $(if ($webview) { $webview.pv } else { 'missing' })"
# Without WebView2 and without a network the setup cannot finish. What does
# someone see who starts the portable version then?
if (-not (Test-Path $exe)) { $exe = 'C:\trial-in\uproot.exe' }
if (Test-Path $exe) {
    $app = Start-Process $exe -PassThru
    Start-Sleep 20
    $app.Refresh()
    $report += "app: running $(-not $app.HasExited), responding $($app.Responding), window '$($app.MainWindowTitle)'"
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $area = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $picture = New-Object Drawing.Bitmap $area.Width, $area.Height
    [Drawing.Graphics]::FromImage($picture).CopyFromScreen($area.Location, [Drawing.Point]::Empty, $area.Size)
    $picture.Save("$out\app.png")
    if (-not $app.HasExited) { Stop-Process -Id $app.Id -Force }
}
$report | Out-File "$out\app.txt" -Encoding utf8

# Then the engine on real programs.
& C:\trial-in\trial.exe C:\trial-in $out *> "$out\trial.log"
"exit code $LASTEXITCODE" | Out-File "$out\done.txt" -Encoding utf8
