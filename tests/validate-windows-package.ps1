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
    Assert-File (Join-Path $Directory 'SLIPI CONTROL.exe') $manifest.executable
    $portable=[IO.Compression.ZipFile]::OpenRead((Join-Path $Directory 'SLIPI CONTROL.zip'))
    try {
        $entries=@($portable.Entries)
        if($entries.Count -ne 1 -or $entries[0].FullName -cne 'SLIPI_CONTROL/SLIPI CONTROL.exe'){throw 'Invalid user-facing portable ZIP'}
        $friendlyExe=Join-Path $temporary 'SLIPI CONTROL.exe'
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entries[0],$friendlyExe,$false)
        Assert-File $friendlyExe $manifest.executable
    }finally{$portable.Dispose()}
    Write-Output 'Windows ZIP, standalone EXE, manifest and hashes verified.'
} finally { Remove-Item -LiteralPath $temporary -Recurse -Force }
