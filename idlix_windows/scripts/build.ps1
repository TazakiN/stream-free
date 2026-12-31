param([switch]$SkipMpvDownload)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$dist = Join-Path $root 'dist'
$helper = Join-Path $root 'turnstile_helper'
$helperPublish = Join-Path $dist 'helper-publish'
if (-not $SkipMpvDownload) { & (Join-Path $PSScriptRoot 'fetch_mpv.ps1') }
Remove-Item $dist -Recurse -Force -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $dist | Out-Null
Push-Location $root
try {
    cargo build --release
    if ($LASTEXITCODE -ne 0) { throw 'Rust release build failed' }
} finally { Pop-Location }

try {
    dotnet publish (Join-Path $helper 'idlix_turnstile.csproj') -c Release -r win-x64 --self-contained false -o $helperPublish -p:EnableSourceControlManagerQueries=false
    if ($LASTEXITCODE -ne 0) { throw 'Turnstile helper publish failed' }
    Copy-Item (Join-Path $root 'target\release\idlix_windows.exe') $dist -Force
    Copy-Item (Join-Path $helperPublish '*') $dist -Force
    Copy-Item (Join-Path $helperPublish '*') $helper -Force
    Copy-Item (Join-Path $root 'runtime\libmpv-2.dll') $dist -Force
    Copy-Item (Join-Path $root 'assets') $dist -Recurse -Force
} finally {
    Remove-Item $helperPublish -Recurse -Force -ErrorAction SilentlyContinue
}

Write-Host "Portable release staged at $dist"
Get-ChildItem -LiteralPath $dist -File -Recurse | Sort-Object FullName | ForEach-Object {
    $relativePath = $_.FullName.Substring($dist.Length + 1)
    '{0,-56} {1,10:N0} bytes' -f $relativePath, $_.Length
}
