# Starts the sign-in service, the chess server and the coach worker from the unzipped folder. Ctrl-C stops all three.
#   powershell -ExecutionPolicy Bypass -File start.ps1
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot

function Read-Settings($path) {
    foreach ($line in Get-Content $path) {
        if ($line -match '^\s*([A-Z_][A-Z0-9_]*)=(.*)$') {
            [Environment]::SetEnvironmentVariable($Matches[1], $Matches[2].Trim().Trim('"'), 'Process')
        }
    }
}
function Invoke-Step($exe, $arguments) {
    & $exe @arguments
    if ($LASTEXITCODE -ne 0) { throw "$exe $arguments failed" }
}

if (-not (Test-Path config\server.env)) { throw 'Copy config\server.env.example to config\server.env and fill it in first.' }
Read-Settings config\server.env
if (-not $env:IAM_DATABASE_URL -or -not $env:CHESS_DATABASE_URL) { throw 'IAM_DATABASE_URL and CHESS_DATABASE_URL are needed in config\server.env.' }
New-Item -ItemType Directory -Force logs | Out-Null
if (-not $env:IAM_LOG_DIR) { $env:IAM_LOG_DIR = 'logs' }
if (-not $env:CHESS_LOG_DIR) { $env:CHESS_LOG_DIR = 'logs' }
if (-not $env:IAM_MAIL_LOG_FILE) { $env:IAM_MAIL_LOG_FILE = 'logs\iam-mail-dev.log' }
if (-not $env:STOCKFISH_PATH) {
    $found = Get-Command stockfish -ErrorAction SilentlyContinue
    if ($found) { $env:STOCKFISH_PATH = $found.Source }
    elseif (Test-Path C:\stockfish\stockfish.exe) { $env:STOCKFISH_PATH = 'C:\stockfish\stockfish.exe' }
    else { Write-Warning 'Stockfish was not found: engine moves and the coach will not work.' }
}

if ($env:SKIP_MIGRATE -ne 'true') { Invoke-Step .\bin\iam-server.exe @('migrate') }
if ($env:TEST_USERS -eq 'true') {
    $port = if ($env:CHESS_PORT) { $env:CHESS_PORT } else { '8080' }
    Invoke-Step .\bin\iam-server.exe @('dev-users', '--out', '.iam-dev', '--chess-origin', "http://localhost:$port")
    Read-Settings .iam-dev\chess-iam.env
}
if ($env:SKIP_MIGRATE -ne 'true') { Invoke-Step .\bin\chess-server.exe @('migrate') }

$running = @()
try {
    $running += Start-Process .\bin\iam-server.exe -NoNewWindow -PassThru
    $running += Start-Process .\bin\chess-server.exe -NoNewWindow -PassThru
    $running += Start-Process .\bin\chess-server.exe -ArgumentList 'worker' -NoNewWindow -PassThru
    while (-not ($running | Where-Object { $_.HasExited })) { Start-Sleep -Seconds 2 }
    Write-Warning 'One of the programs stopped; see the logs folder. Stopping the others.'
}
finally {
    $running | Where-Object { -not $_.HasExited } | Stop-Process -Force
}
