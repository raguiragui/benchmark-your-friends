# Benchmark Your Friends uninstaller (Windows, no admin needed).
# Stops the runner, unregisters SteamVR, removes shortcuts, the
# scheduled task, the Add/Remove Programs entry and (with --purge)
# config.json + sessions/. Use -KeepData to keep sessions/config.
param([switch]$KeepData)
$exe = Join-Path $env:USERPROFILE "benchmark-your-friends\benchmark-your-friends.exe"
if (-not (Test-Path $exe)) {
    Write-Host "benchmark-your-friends.exe not found at $exe (already uninstalled?)"
    exit 1
}
if ($KeepData) {
    & $exe uninstall --yes --remove-exe
} else {
    & $exe uninstall --yes --purge --remove-exe
}
Write-Host "Uninstalled."
