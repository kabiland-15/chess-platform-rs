# Starts the chess server (or, with -Worker, the coach's worker) with the settings in chess.env.
param([switch]$Worker, [string]$Home_ = "C:\chess")
$ErrorActionPreference = "Stop"

Get-Content (Join-Path $Home_ "chess.env") | ForEach-Object {
    $line = $_.Trim()
    if ($line -and -not $line.StartsWith("#")) {
        $name, $value = $line.Split("=", 2)
        [Environment]::SetEnvironmentVariable($name.Trim(), $value.Trim(), "Process")
    }
}
$exe = Join-Path $Home_ "chess-server.exe"
if ($Worker) { & $exe worker } else { & $exe }
exit $LASTEXITCODE
