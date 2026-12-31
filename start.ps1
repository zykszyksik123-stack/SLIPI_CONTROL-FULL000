param([switch]$SkipUpdate)
$ErrorActionPreference = 'Stop'
$projectRoot = $PSScriptRoot
foreach ($tool in @('node','npm.cmd','cargo')) {
    if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "Required tool not found: $tool. See README.md." }
}
# Only source files are replaced. User data and clips stay outside this tree.
if (-not $SkipUpdate) {
    & node (Join-Path $projectRoot 'scripts\source-update.mjs') apply --root $projectRoot
    if ($LASTEXITCODE -ne 0) { Write-Warning 'Source update was not applied. Continuing with local files. See README.md for offline/conflict recovery.' }
}
$env:SLIPI_SOURCE_DIR = $projectRoot
Push-Location (Join-Path $projectRoot 'apps\slipi')
try {
    $lockHash = (Get-FileHash -LiteralPath 'package-lock.json' -Algorithm SHA256).Hash
    $stamp = Join-Path $PWD 'node_modules\.slipi-lock'
    if (-not (Test-Path -LiteralPath $stamp) -or (Get-Content -LiteralPath $stamp -Raw).Trim() -ne $lockHash) {
        & npm.cmd ci
        if ($LASTEXITCODE -ne 0) { throw 'npm ci failed' }
        [IO.File]::WriteAllText($stamp, $lockHash)
    }
    & npm.cmd run build
    if ($LASTEXITCODE -ne 0) { throw 'Frontend build failed' }
} finally { Pop-Location }
Push-Location $projectRoot
try {
    & cargo build --locked --release -p slipi-control
    if ($LASTEXITCODE -ne 0) { throw 'Native build failed. The source backup is in .slipi-updates.' }
    $targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $projectRoot 'target' }
    & (Join-Path $targetRoot 'release\slipi-control.exe')
} finally { Pop-Location }
