# The Windows zip, built on Windows. Needs ChessPlatform, IAM and logbook side by side.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$iam = (Resolve-Path $(if ($env:IAM_DIR) { $env:IAM_DIR } else { "$root\..\IAM" })).Path
$name = 'chess-bundle-windows-x86_64'
$out = "$root\target\package\$name"

Push-Location $root; cargo build --release -p server; if ($LASTEXITCODE -ne 0) { throw 'chess build failed' }; Pop-Location
Push-Location $iam; cargo build --release -p iam-server; if ($LASTEXITCODE -ne 0) { throw 'IAM build failed' }; Pop-Location

if (Test-Path "$out\config\server.env") { throw "$out has your settings (config\server.env) and perhaps keys. Move that folder away first; nothing was changed." }
if (Test-Path $out) { Remove-Item -Recurse -Force $out }
New-Item -ItemType Directory -Force "$out\bin", "$out\config", "$out\sql" | Out-Null
Copy-Item "$root\target\release\chess-server.exe", "$iam\target\release\iam-server.exe" "$out\bin"
Copy-Item "$PSScriptRoot\start.ps1", "$PSScriptRoot\README.txt" $out
Copy-Item "$PSScriptRoot\server.env.example" "$out\config"
Copy-Item "$PSScriptRoot\dev-databases.sql" "$out\sql"
Copy-Item "$root\deploy\mysql-setup.sql" "$out\sql\chess-setup.sql"
Copy-Item "$iam\deploy\mysql-setup.sql" "$out\sql\iam-setup.sql"
Compress-Archive -Path $out -DestinationPath "$out.zip" -Force
Write-Host "Made $out.zip"
