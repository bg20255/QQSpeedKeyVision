# QSpeedKeyVision - Windows Release Packaging
# Usage: powershell -ExecutionPolicy Bypass -File .\scripts\build_release.ps1
$ErrorActionPreference = 'Continue'

$root = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location $root

Write-Host '[1/4] Running tests...'
& cargo test --lib 2>&1 | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'Unit tests failed.' }

Write-Host '[2/4] Building release binary...'
& cargo build --release 2>&1 | Out-Host
if ($LASTEXITCODE -ne 0) { throw 'Release build failed.' }

$versionMatch = Select-String -Path (Join-Path $root 'Cargo.toml') -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
if (-not $versionMatch) { throw 'Unable to read package version from Cargo.toml.' }
$version = $versionMatch.Matches[0].Groups[1].Value
$staging = Join-Path $root "dist\QSpeedKeyVision-v$version"
if (Test-Path $staging) { Remove-Item $staging -Recurse -Force }
New-Item -ItemType Directory -Path $staging -Force | Out-Null

Write-Host '[3/4] Staging portable files...'
Copy-Item (Join-Path $root 'target\release\QSpeedKeyVision.exe') $staging
New-Item -ItemType Directory -Path (Join-Path $staging 'assets\keys') -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $staging 'assets\branding') -Force | Out-Null
foreach ($file in @('atlas.json', 'keys_atlas.bgra', 'effects_atlas.bgra')) {
    Copy-Item (Join-Path $root "assets\keys\$file") (Join-Path $staging 'assets\keys') -ErrorAction SilentlyContinue
}
Copy-Item (Join-Path $root 'assets\branding\icon.ico') (Join-Path $staging 'assets\branding\icon.ico')
Copy-Item (Join-Path $root 'README.md') $staging
Copy-Item (Join-Path $root 'LICENSE') $staging
if (Test-Path (Join-Path $root 'docs\images')) {
    New-Item -ItemType Directory -Path (Join-Path $staging 'docs\images') -Force | Out-Null
    Copy-Item (Join-Path $root 'docs\images\*') (Join-Path $staging 'docs\images') -Force -ErrorAction SilentlyContinue
}

$zip = Join-Path $root "dist\QSpeedKeyVision-v$version-win64.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $staging '*') -DestinationPath $zip -CompressionLevel Optimal

Write-Host '[4/4] Done.'
$hash = (Get-FileHash $zip -Algorithm SHA256).Hash
Write-Host "ZIP      : $zip"
Write-Host "SHA256   : $hash"
Write-Host "EXE      : $(Join-Path $staging 'QSpeedKeyVision.exe')"
