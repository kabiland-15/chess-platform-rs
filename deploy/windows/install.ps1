# Installs a built chess server on Windows as two start-up tasks. From the repository, after
# `cargo build --release -p server`, in an Administrator PowerShell:
#     powershell -ExecutionPolicy Bypass -File deploy\windows\install.ps1
# Safe to run again (an upgrade): C:\chess\chess.env is never overwritten.
param([string]$Target = "C:\chess")
$ErrorActionPreference = "Stop"

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { throw "Run this in an Administrator PowerShell." }
$repo = Resolve-Path (Join-Path $PSScriptRoot "..\..")
$built = Join-Path $repo "target\release\chess-server.exe"
if (-not (Test-Path $built)) { throw "Build first: cargo build --release -p server" }

$tasks = "ChessServer", "ChessCoach"
foreach ($task in $tasks) { Stop-ScheduledTask -TaskName $task -ErrorAction SilentlyContinue }
Start-Sleep -Seconds 2

New-Item -ItemType Directory -Force -Path $Target, (Join-Path $Target "logs") | Out-Null
Copy-Item $built (Join-Path $Target "chess-server.exe") -Force
Copy-Item (Join-Path $PSScriptRoot "run.ps1") (Join-Path $Target "run.ps1") -Force
$envFile = Join-Path $Target "chess.env"
if (-not (Test-Path $envFile)) {
    Copy-Item (Join-Path $PSScriptRoot "chess.env.example") $envFile
    Write-Host "Created $envFile : edit it before starting."
}
# Only administrators, the system and the service account may read the folder (the settings hold a password). The account
# may write logs and nothing else.
icacls $Target /inheritance:r /grant:r "Administrators:(OI)(CI)F" "SYSTEM:(OI)(CI)F" "NT AUTHORITY\LOCAL SERVICE:(OI)(CI)RX" | Out-Null
icacls (Join-Path $Target "logs") /grant:r "NT AUTHORITY\LOCAL SERVICE:(OI)(CI)M" | Out-Null

$who = New-ScheduledTaskPrincipal -UserId "NT AUTHORITY\LOCAL SERVICE" -LogonType ServiceAccount
$when = New-ScheduledTaskTrigger -AtStartup
$how = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -RestartCount 999 `
    -RestartInterval (New-TimeSpan -Minutes 1) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries
foreach ($task in $tasks) {
    $flag = if ($task -eq "ChessCoach") { " -Worker" } else { "" }
    $run = New-ScheduledTaskAction -Execute "powershell.exe" -WorkingDirectory $Target `
        -Argument "-NoProfile -ExecutionPolicy Bypass -File `"$Target\run.ps1`" -Home_ `"$Target`"$flag"
    Register-ScheduledTask -TaskName $task -Action $run -Trigger $when -Principal $who -Settings $how -Force | Out-Null
}
Write-Host "Installed. Edit $envFile, then:  Start-ScheduledTask ChessServer; Start-ScheduledTask ChessCoach"
Write-Host "Check:  curl.exe http://127.0.0.1:8080/api/v1/health"
