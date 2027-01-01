$ErrorActionPreference='Stop'
. (Join-Path $PSScriptRoot '..\scripts\binary-update.ps1')
function Assert($Condition,[string]$Message) { if (-not $Condition) { throw $Message } }
function Reject([scriptblock]$Action,[string]$Message) { try { & $Action } catch { return };throw $Message }
$homePath=Join-Path ([IO.Path]::GetTempPath()) ('slipi-binary-test-'+[guid]::NewGuid())
[IO.Directory]::CreateDirectory($homePath) | Out-Null
try {
    foreach ($testVersion in @('0.3.2','0.3.3')) {
        $source=Join-Path $homePath ($testVersion+'.rs')
        $program='fn main(){let exe=std::env::current_exe().unwrap();std::fs::write(exe.parent().unwrap().join("opened-version"),"VERSION").unwrap();let args:Vec<_>=std::env::args().collect();if args.iter().any(|x|x=="--fail-launch"){return}if let Some(i)=args.iter().position(|x|x=="--update-ready"){std::fs::write(&args[i+1],format!("{{\"pid\":{},\"version\":\"VERSION\"}}",std::process::id())).unwrap();std::thread::sleep(std::time::Duration::from_millis(600));}}'.Replace('VERSION',$testVersion)
        [IO.File]::WriteAllText($source,$program)
        & rustc --crate-name slipi_update_test $source -o (Join-Path $homePath ($testVersion+'.exe'))
        if ($LASTEXITCODE -ne 0) { throw 'Test executable compilation failed' }
    }
    $repo='zykszyksik123-stack/SLIPI_CONTROL-FULL000'
    $new=Join-Path $homePath '0.3.3.exe'
    $record=@{name='SLIPI_CONTROL.exe';sha256=(Get-FileHash -LiteralPath $new -Algorithm SHA256).Hash;size=(Get-Item -LiteralPath $new).Length}
    & { function Get-FileHash { throw 'Unavailable in launcher environment' }; Assert-File $new $record }
    $manifest=@{schema=1;repository=$repo;platform='windows-x64';version='0.3.3';executable=$record;archive=@{name='SLIPI_CONTROL-0.3.3-windows-x64.zip';url="https://github.com/$repo/releases/download/v0.3.3/SLIPI_CONTROL-0.3.3-windows-x64.zip";sha256=('a'*64);size=1}}
    Assert-Manifest $manifest $repo '0.3.3'
    $bad=$manifest.Clone();$bad.repository='foreign/repo';Reject { Assert-Manifest $bad $repo '0.3.3' } 'Foreign repository accepted'
    Reject { Assert-Version '../outside' } 'Invalid version accepted'
    Reject { Get-Transaction $homePath '../outside' } 'Traversal transaction accepted'
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $zip=Join-Path $homePath 'good.zip';$archive=[IO.Compression.ZipFile]::Open($zip,'Create')
    [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive,$new,'SLIPI_CONTROL/SLIPI_CONTROL.exe') | Out-Null;$archive.Dispose()
    Expand-Binary $zip (Join-Path $homePath 'extracted.exe') $manifest
    $badZip=Join-Path $homePath 'bad.zip';$archive=[IO.Compression.ZipFile]::Open($badZip,'Create')
    [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive,$new,'SLIPI_CONTROL/../outside.exe') | Out-Null;$archive.Dispose()
    Reject { Expand-Binary $badZip (Join-Path $homePath 'bad.exe') $manifest } 'Unsafe archive accepted'
    $corrupt=@{size=$record.size;sha256=('f'*64)};Reject { Assert-File $new $corrupt } 'Corrupt hash accepted'
    $quoted=Quote-Argument 'C:\folder with spaces\';Assert ($quoted -eq '"C:\folder with spaces\\"') 'Trailing slash argument quoting failed'
    # Exercise the same CLI boundary as CI: dot-sourcing the worker must not reset the supplied version.
    $packageVersion=(Read-Json (Join-Path $PSScriptRoot '..\apps\slipi\package.json')).version
    $packageDirectory=Join-Path $homePath 'release package'
    & node (Join-Path $PSScriptRoot '..\scripts\windows-release.mjs') --exe $new --out $packageDirectory --version $packageVersion
    Assert ($LASTEXITCODE -eq 0) 'Windows package creation failed'
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'validate-windows-package.ps1') -Directory $packageDirectory -Version $packageVersion
    Assert ($LASTEXITCODE -eq 0) 'Windows package CLI validation failed'
    try {
        $ErrorActionPreference='Continue'
        $wrongVersionOutput=& powershell.exe -NoProfile -ExecutionPolicy Bypass -File (Join-Path $PSScriptRoot 'validate-windows-package.ps1') -Directory $packageDirectory -Version '999999.999999.999999' 2>&1
        $wrongVersionExit=$LASTEXITCODE
    } finally { $ErrorActionPreference='Stop' }
    Assert ($wrongVersionExit -ne 0 -and ($wrongVersionOutput -join "`n") -match 'Invalid Windows manifest') 'Windows package CLI did not reject a mismatched version correctly'
    foreach ($scenario in @('success','launch-failure','late-edit','cancel')) {
        $Root=Join-Path $homePath $scenario;[IO.Directory]::CreateDirectory($Root) | Out-Null
        $exe=Join-Path $Root 'SLIPI_CONTROL.exe';[IO.File]::Copy((Join-Path $homePath '0.3.2.exe'),$exe)
        [IO.File]::WriteAllText((Join-Path $Root 'settings.json'),'keep user settings')
        $Transaction=[guid]::NewGuid().ToString();$directory=Join-Path (Get-UpdatesRoot $Root) $Transaction
        [IO.Directory]::CreateDirectory($directory) | Out-Null
        [IO.File]::Copy($new,(Join-Path $directory 'new.exe'))
        $original=@{sha256=(Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash;size=(Get-Item -LiteralPath $exe).Length}
        $parent=if($scenario -eq 'cancel'){$PID}else{2147483647}
        $arguments=if($scenario -eq 'launch-failure'){@('--fail-launch')}else{@()}
        Write-Json (Join-Path $directory 'prepared.json') @{schema=1;root=$Root;executable=$exe;parentPid=$parent;currentVersion='0.3.2';repository=$repo;manifest=$manifest;original=$original;arguments=$arguments}
        if($scenario -eq 'late-edit'){[IO.File]::AppendAllText($exe,'late user change')}
        if($scenario -eq 'cancel'){[IO.File]::WriteAllText((Join-Path $directory 'cancel'),'cancel')}
        if($scenario -eq 'success') {
            Apply-Update
            Assert ((Read-Json (Join-Path $directory 'status.json')).phase -eq 'complete') 'Readiness not acknowledged'
            Assert-File $exe $record
            Start-Sleep -Milliseconds 900
        } else {
            Reject { Apply-Update } "Scenario $scenario should fail"
            Assert ((Read-Json (Join-Path $directory 'status.json')).phase -eq 'failed') 'Failure not reported'
            if($scenario -ne 'late-edit'){Assert-File $exe $original}
            if($scenario -eq 'launch-failure') {
                Start-Sleep -Milliseconds 500
                Assert ((Get-Content -LiteralPath (Join-Path $Root 'opened-version') -Raw) -eq '0.3.2') 'Previous executable did not reopen'
            }
        }
        Assert ((Get-Content -LiteralPath (Join-Path $Root 'settings.json') -Raw) -eq 'keep user settings') 'User settings changed'
    }
    Write-Output 'Windows updater: manifest/URL/hash/ZIP validation, package CLI version validation, quoting, real EXE replacement and readiness, rollback/reopen, late edits, cancellation and user settings: OK'
} finally { Remove-Item -LiteralPath $homePath -Recurse -Force }
