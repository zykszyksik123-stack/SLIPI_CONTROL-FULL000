param([switch]$SkipInstall)
$ErrorActionPreference = 'Stop'
$projectRoot = $PSScriptRoot
& node --test (Join-Path $projectRoot 'tests\source-update.test.mjs')
if ($LASTEXITCODE -ne 0) { throw 'Source updater tests failed' }
Push-Location (Join-Path $projectRoot 'apps\slipi')
try {
    if (-not $SkipInstall) {
        npm ci
        if ($LASTEXITCODE -ne 0) { throw 'npm ci failed' }
    }
    npm test
    if ($LASTEXITCODE -ne 0) { throw 'Frontend tests failed' }
    npm run build
    if ($LASTEXITCODE -ne 0) { throw 'Frontend build failed' }
} finally { Pop-Location }
Push-Location $projectRoot
try {
    cargo test --locked --release -p slipi-control
    if ($LASTEXITCODE -ne 0) { throw 'Native tests failed' }
    cargo build --locked --release -p slipi-control
    if ($LASTEXITCODE -ne 0) { throw 'Native build failed' }
    $targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $projectRoot 'target' }
    New-Item -ItemType Directory -Force (Join-Path $projectRoot 'release') | Out-Null
    Copy-Item -LiteralPath (Join-Path $targetRoot 'release\slipi-control.exe') -Destination (Join-Path $projectRoot 'release\SLIPI_CONTROL.exe')
    Write-Output 'Ready: release\SLIPI_CONTROL.exe'
} finally { Pop-Location }
