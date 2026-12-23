param(
    [switch]$Desktop
)

$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
$sourceExe = Join-Path $repoRoot "target\release\system-dashboard.exe"
if (-not (Test-Path -LiteralPath $sourceExe)) {
    throw "Release-Build nicht gefunden: $sourceExe`nBitte zuerst 'cargo build --locked --release' ausführen."
}

$running = Get-Process -Name "system-dashboard" -ErrorAction SilentlyContinue
if ($running) {
    throw "System Dashboard läuft noch. Bitte die Anwendung vor der Installation beenden."
}

$installDir = Join-Path $env:LOCALAPPDATA "Programs\SystemDashboard"
$targetExe = Join-Path $installDir "system-dashboard.exe"
$startMenuDir = Join-Path $env:APPDATA "Microsoft\Windows\Start Menu\Programs"
$shortcutPath = Join-Path $startMenuDir "System Dashboard.lnk"

New-Item -ItemType Directory -Path $installDir -Force | Out-Null
New-Item -ItemType Directory -Path $startMenuDir -Force | Out-Null
Copy-Item -LiteralPath $sourceExe -Destination $targetExe -Force

$shell = New-Object -ComObject WScript.Shell
$shortcut = $shell.CreateShortcut($shortcutPath)
$shortcut.TargetPath = $targetExe
$shortcut.WorkingDirectory = $installDir
$shortcut.IconLocation = "$targetExe,0"
$shortcut.Description = "Live-Systemdashboard für Windows"
$shortcut.Save()

if ($Desktop) {
    $desktopDir = [Environment]::GetFolderPath("Desktop")
    $desktopShortcut = $shell.CreateShortcut((Join-Path $desktopDir "System Dashboard.lnk"))
    $desktopShortcut.TargetPath = $targetExe
    $desktopShortcut.WorkingDirectory = $installDir
    $desktopShortcut.IconLocation = "$targetExe,0"
    $desktopShortcut.Description = "Live-Systemdashboard für Windows"
    $desktopShortcut.Save()
}

Write-Host "System Dashboard installiert: $targetExe"
Write-Host "Startmenü-Eintrag: $shortcutPath"
