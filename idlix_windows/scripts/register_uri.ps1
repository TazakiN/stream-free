param([ValidateSet('register','unregister')][string]$Action = 'register')
$ErrorActionPreference = 'Stop'
$keyPath = 'HKCU:\Software\Classes\idlix'
if ($Action -eq 'unregister') {
    Remove-Item -LiteralPath $keyPath -Recurse -Force -ErrorAction SilentlyContinue
    exit 0
}
$exe = Join-Path (Split-Path $PSScriptRoot -Parent) 'dist\idlix_windows.exe'
if (-not (Test-Path -LiteralPath $exe)) { throw "Application not found: $exe" }
New-Item -Path (Join-Path $keyPath 'shell\open\command') -Force | Out-Null
Set-Item -LiteralPath $keyPath -Value 'URL:IDLIX Protocol'
New-ItemProperty -LiteralPath $keyPath -Name 'URL Protocol' -Value '' -PropertyType String -Force | Out-Null
Set-Item -LiteralPath (Join-Path $keyPath 'shell\open\command') -Value ('"{0}" "%1"' -f $exe)
