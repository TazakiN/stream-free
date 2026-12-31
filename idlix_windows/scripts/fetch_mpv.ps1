param([string]$Destination = (Join-Path (Split-Path $PSScriptRoot -Parent) 'runtime'))
$ErrorActionPreference = 'Stop'
$tag = '20261210'
$assetName = 'mpv-dev-x86_64-20261210-git-afd386480c.7z'
$expectedSha256 = '9F7CB0C52E4E1297AA5AB2E33FE59273B81646A8D93B9361042D8D4C875D3AF5'
$uri = "https://github.com/shinchiro/mpv-winbuild-cmake/releases/download/$tag/$assetName"
$archive = Join-Path $env:TEMP $assetName
New-Item -ItemType Directory -Force -Path $Destination | Out-Null
Invoke-WebRequest -Uri $uri -OutFile $archive
$actual = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
if ($actual -ne $expectedSha256) { throw "SHA-256 mismatch for $assetName (got $actual)" }
$listing = & tar.exe -tf $archive
if ($LASTEXITCODE -ne 0 -or -not ($listing -contains 'libmpv-2.dll')) { throw 'Pinned archive does not contain libmpv-2.dll' }
& tar.exe -xf $archive -C $Destination libmpv-2.dll
if ($LASTEXITCODE -ne 0) { throw 'Could not extract libmpv-2.dll' }
$dll = Join-Path $Destination 'libmpv-2.dll'
if (-not (Test-Path -LiteralPath $dll)) { throw 'libmpv-2.dll was not extracted' }
Write-Host "Verified $assetName SHA256 $actual"
Write-Host "Installed $dll"
