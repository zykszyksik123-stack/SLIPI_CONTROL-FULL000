param([Parameter(Mandatory=$true)][string]$Directory,[Parameter(Mandatory=$true)][Alias('Version')][string]$ReleaseVersion)
$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot '..\scripts\binary-update.ps1')
$manifest=Read-Json (Join-Path $Directory 'latest-windows.json')
$repository=(Read-Json (Join-Path $PSScriptRoot '..\update-config.json')).repository
Assert-Manifest $manifest $repository $ReleaseVersion
Assert-File (Join-Path $Directory $manifest.archive.name) $manifest.archive
$temporary=Join-Path ([IO.Path]::GetTempPath()) ('slipi-package-test-'+[guid]::NewGuid())
[IO.Directory]::CreateDirectory($temporary) | Out-Null
try {
    $exe=Join-Path $temporary 'SLIPI_CONTROL.exe'
    Expand-Binary (Join-Path $Directory $manifest.archive.name) $exe $manifest
    Assert-File (Join-Path $Directory "SLIPI_CONTROL-$ReleaseVersion-windows-x64.exe") $manifest.executable
    Write-Output 'Windows ZIP, standalone EXE, manifest and hashes verified.'
} finally { Remove-Item -LiteralPath $temporary -Recurse -Force }
