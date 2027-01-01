param([string]$Executable)
$ErrorActionPreference='Stop'
if(-not $Executable){$Executable=(Get-Command node.exe).Source}
$root=Join-Path ([IO.Path]::GetTempPath()) ('slipi-install-test-'+[guid]::NewGuid())
[IO.Directory]::CreateDirectory($root)|Out-Null
[IO.File]::WriteAllText((Join-Path $root 'ALLOW_INSTALL_TEST'),'isolated test')
try {
    $installer=Join-Path $PSScriptRoot '..\scripts\install-user.ps1'
    $encoded=Join-Path $root 'installer.ps1'
    [IO.File]::WriteAllText($encoded,[IO.File]::ReadAllText($installer),(New-Object Text.UTF8Encoding $true))
    $result= & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $encoded -Executable $Executable -TestRoot $root -Mode Install
    if($LASTEXITCODE -ne 0){throw 'Installation failed'}
    $state=$result|ConvertFrom-Json
    if((Get-FileHash -LiteralPath $state.executable).Hash -ne (Get-FileHash -LiteralPath $Executable).Hash){throw 'Installed file mismatch'}
    if([IO.Path]::GetFileName($state.executable) -cne 'SLIPI CONTROL.exe'){throw 'Wrong EXE name'}
    $shell=New-Object -ComObject WScript.Shell
    foreach($folder in @('Desktop','Start Menu')){
        $lnk=Join-Path $root ($folder+'\SLIPI CONTROL.lnk')
        if(-not(Test-Path -LiteralPath $lnk)){throw 'Missing shortcut'}
        $link=$shell.CreateShortcut($lnk)
        if($link.TargetPath -ine $state.executable -or $link.WorkingDirectory -ine (Split-Path $state.executable) -or $link.IconLocation -ine ($state.executable+',0')){throw 'Incorrect shortcut target/icon'}
        [Runtime.InteropServices.Marshal]::FinalReleaseComObject($link)|Out-Null
    }
    [Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell)|Out-Null
    # Second installation exercises atomic replacement without touching the real registry/Desktop.
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $encoded -Executable $Executable -TestRoot $root -Mode Install | Out-Null
    if($LASTEXITCODE -ne 0){throw 'Reinstallation failed'}
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $encoded -Executable $Executable -TestRoot $root -Mode Shortcut | Out-Null
    if($LASTEXITCODE -ne 0){throw 'Portable shortcut failed'}
    Write-Output 'PASS: isolated install, repeat install, exact EXE/shortcut name, icon and targets, portable shortcut'
} finally {
    $resolved=[IO.Path]::GetFullPath($root)
    $temporary=[IO.Path]::GetFullPath([IO.Path]::GetTempPath())
    if($resolved.StartsWith($temporary,[StringComparison]::OrdinalIgnoreCase) -and (Test-Path -LiteralPath (Join-Path $resolved 'ALLOW_INSTALL_TEST'))){Remove-Item -LiteralPath $resolved -Recurse -Force}
}
