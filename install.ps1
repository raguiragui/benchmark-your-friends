# Benchmark Your Friends installer (Windows, no admin needed).
# Copies benchmark-your-friends.exe from this folder to %USERPROFILE%\benchmark-your-friends,
# registers it with SteamVR (autolaunch), creates Desktop + Start Menu
# shortcuts, a GUI-at-logon scheduled task and an Add/Remove Programs
# entry. Re-run any time to update / repair the install.
$ErrorActionPreference = "Continue"
$src = Join-Path $PSScriptRoot "benchmark-your-friends.exe"
if (-not (Test-Path $src)) {
    Write-Host "benchmark-your-friends.exe not found next to install.ps1 ($src)"
    Write-Host "Build first:  cargo build --release --target x86_64-pc-windows-gnu"
    exit 1
}
$destDir = Join-Path $env:USERPROFILE "benchmark-your-friends"
New-Item -ItemType Directory -Force -Path $destDir | Out-Null
Copy-Item $src (Join-Path $destDir "benchmark-your-friends.exe") -Force
& (Join-Path $destDir "benchmark-your-friends.exe") install --dir $destDir
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Write-Host ""
Write-Host "Installed. SteamVR will now launch the recorder on startup;"
Write-Host "the GUI opens at logon. Uninstall via Settings > Apps,"
Write-Host "or run uninstall.ps1 / 'benchmark-your-friends.exe uninstall --remove-exe'."
