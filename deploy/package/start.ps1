# Starts the sign-in service, the chess server and the coach worker from the unzipped folder. Ctrl-C stops them.
# RUN in config\server.env picks the part: all (default), iam (only sign-in) or chess (sign-in runs elsewhere).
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

$run = if ($env:RUN) { $env:RUN } else { 'all' }
if ($run -notin 'all', 'iam', 'chess') { throw "RUN=$run in config\server.env is not one of: all, iam, chess." }
$runIam = $run -ne 'chess'
$runChess = $run -ne 'iam'
if ($runIam -and -not $env:IAM_DATABASE_URL) { throw 'IAM_DATABASE_URL is needed in config\server.env.' }
if ($runChess -and -not $env:CHESS_DATABASE_URL) { throw 'CHESS_DATABASE_URL is needed in config\server.env.' }
if ($env:TEST_USERS -eq 'true' -and ($run -ne 'all' -or $env:IAM_PUBLIC_URL -or $env:CHESS_PUBLIC_URL)) {
    throw 'TEST_USERS=true is only for trying it on this machine. Remove it, and make people with bin\iam-server.exe user create.'
}
if ($run -eq 'chess' -and -not $env:IAM_PUBLIC_URL -and -not $env:CHESS_IAM_ISSUER) { throw 'RUN=chess needs IAM_PUBLIC_URL, the address of the sign-in service.' }

# Applied last, so that the addresses in server.env win over anything a generated file still says.
function Set-PublicUrls {
    if ($env:IAM_PUBLIC_URL) {
        $env:IAM_PUBLIC_URL = $env:IAM_PUBLIC_URL.TrimEnd('/')
        $env:IAM_ISSUER = $env:IAM_PUBLIC_URL
        $env:CHESS_IAM_ISSUER = $env:IAM_PUBLIC_URL
        if ($env:IAM_PUBLIC_URL -like 'https://*') { $env:IAM_PUBLIC_FACING = 'true' }
    }
    if ($env:CHESS_PUBLIC_URL) {
        $env:CHESS_PUBLIC_URL = $env:CHESS_PUBLIC_URL.TrimEnd('/')
        $env:CHESS_CORS_ORIGINS = $env:CHESS_PUBLIC_URL
        if ($env:CHESS_PUBLIC_URL -like 'https://*') { $env:CHESS_PUBLIC_FACING = 'true' }
    }
}
Set-PublicUrls

New-Item -ItemType Directory -Force logs | Out-Null
if (-not $env:IAM_LOG_DIR) { $env:IAM_LOG_DIR = 'logs' }
if (-not $env:CHESS_LOG_DIR) { $env:CHESS_LOG_DIR = 'logs' }
if (-not $env:IAM_MAIL_LOG_FILE) { $env:IAM_MAIL_LOG_FILE = 'logs\iam-mail-dev.log' }
if ($runChess -and -not $env:STOCKFISH_PATH) {
    $found = Get-Command stockfish -ErrorAction SilentlyContinue
    if ($found) { $env:STOCKFISH_PATH = $found.Source }
    elseif (Test-Path C:\stockfish\stockfish.exe) { $env:STOCKFISH_PATH = 'C:\stockfish\stockfish.exe' }
    else { Write-Warning 'Stockfish was not found: engine moves and the coach will not work.' }
}
$board = if ($env:CHESS_PUBLIC_URL) { $env:CHESS_PUBLIC_URL } else { 'http://localhost:' + $(if ($env:CHESS_PORT) { $env:CHESS_PORT } else { '8080' }) }

if ($runIam -and $env:SKIP_MIGRATE -ne 'true') { Invoke-Step .\bin\iam-server.exe @('migrate') }

# Tell the sign-in service where the board is (again on every start), and give the chess server its settings the first time.
if ($env:TEST_USERS -eq 'true') {
    Invoke-Step .\bin\iam-server.exe @('dev-users', '--out', '.iam-dev', '--chess-origin', $board)
    Read-Settings .iam-dev\chess-iam.env
}
elseif ($runIam) {
    $generated = 'config\chess-iam.env'
    if ($runChess -and -not $env:CHESS_IAM_API_CLIENT_SECRET -and -not (Test-Path $generated)) {
        $printed = & .\bin\iam-server.exe setup-chess --chess-origin $board --rotate-secret
        if ($LASTEXITCODE -ne 0) { throw 'setup-chess failed' }
        ($printed -split "`n") | Where-Object { $_ -match '^  CHESS_' } | ForEach-Object { $_.Trim() } | Set-Content $generated
        Write-Host "Wrote the chess server's sign-in settings to $generated"
    }
    elseif ($env:CHESS_PUBLIC_URL -or $runChess) {
        Invoke-Step .\bin\iam-server.exe @('setup-chess', '--chess-origin', $board)
    }
    if ($runChess -and (Test-Path $generated)) {
        Read-Settings $generated
        Read-Settings config\server.env
    }
}
Set-PublicUrls
if ($runChess -and -not $env:CHESS_AUTH) { $env:CHESS_AUTH = 'iam' }
if ($runChess -and $env:SKIP_MIGRATE -ne 'true') { Invoke-Step .\bin\chess-server.exe @('migrate') }

$running = @()
try {
    if ($runIam) { $running += Start-Process .\bin\iam-server.exe -NoNewWindow -PassThru }
    if ($runChess) {
        $running += Start-Process .\bin\chess-server.exe -NoNewWindow -PassThru
        $running += Start-Process .\bin\chess-server.exe -ArgumentList 'worker' -NoNewWindow -PassThru
    }
    while (-not ($running | Where-Object { $_.HasExited })) { Start-Sleep -Seconds 2 }
    Write-Warning 'One of the programs stopped; see the logs folder. Stopping the others.'
}
finally {
    $running | Where-Object { -not $_.HasExited } | Stop-Process -Force
}
