param(
    [ValidateSet('Install','Shortcut')][string]$Mode='Install',
    [Parameter(Mandatory=$true)][string]$Executable,
    [ValidateSet('ru','en')][string]$Language='ru',
    [string]$TestRoot
)
$ErrorActionPreference='Stop'
function Get-InstallSha256([string]$File) {
    $stream=[IO.File]::OpenRead($File);$algorithm=[Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($algorithm.ComputeHash($stream)).Replace('-','') }
    finally { $algorithm.Dispose();$stream.Dispose() }
}
[Console]::OutputEncoding=New-Object Text.UTF8Encoding $false
$source=[IO.Path]::GetFullPath($Executable)
if(-not(Test-Path -LiteralPath $source -PathType Leaf) -or [IO.Path]::GetExtension($source) -ine '.exe'){throw 'The application EXE was not found'}
if($TestRoot){
    $test=[IO.Path]::GetFullPath($TestRoot)
    if(-not(Test-Path -LiteralPath (Join-Path $test 'ALLOW_INSTALL_TEST'))){throw 'Installation test root is not marked'}
    $install=Join-Path $test 'Programs\SLIPI CONTROL'
    $desktop=Join-Path $test 'Desktop'
    $menu=Join-Path $test 'Start Menu'
}else{
    $install=Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Programs\SLIPI CONTROL'
    $desktop=[Environment]::GetFolderPath('DesktopDirectory')
    $menu=Join-Path ([Environment]::GetFolderPath('Programs')) 'SLIPI CONTROL'
}
foreach($folder in @($install,$desktop,$menu)){
    if(Test-Path -LiteralPath $folder){if((Get-Item -LiteralPath $folder -Force).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Installation destination cannot be a link'}}
}
$target=if($Mode -eq 'Install'){Join-Path $install 'SLIPI CONTROL.exe'}else{$source}
if($Mode -eq 'Install'){
    [IO.Directory]::CreateDirectory($install) | Out-Null
    if($source -ine $target){
        $stage=Join-Path $install ('install-'+[guid]::NewGuid()+'.tmp')
        try{
            [IO.File]::Copy($source,$stage,$false)
            if((Get-InstallSha256 $stage) -ne (Get-InstallSha256 $source)){throw 'Installed file verification failed'}
            if(Test-Path -LiteralPath $target){[IO.File]::Replace($stage,$target,[NullString]::Value)}else{[IO.File]::Move($stage,$target)}
        }finally{if(Test-Path -LiteralPath $stage){Remove-Item -LiteralPath $stage -Force}}
    }
}
[IO.Directory]::CreateDirectory($desktop) | Out-Null
[IO.Directory]::CreateDirectory($menu) | Out-Null
$shell=New-Object -ComObject WScript.Shell
try{
    foreach($shortcut in @((Join-Path $desktop 'SLIPI CONTROL.lnk'),(Join-Path $menu 'SLIPI CONTROL.lnk'))){
        $link=$shell.CreateShortcut($shortcut)
        $link.TargetPath=$target
        $link.WorkingDirectory=[IO.Path]::GetDirectoryName($target)
        $link.IconLocation=$target+',0'
        $link.Description='SLIPI CONTROL'
        $link.Save()
        [Runtime.InteropServices.Marshal]::FinalReleaseComObject($link) | Out-Null
    }
}finally{[Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell) | Out-Null}
if($Mode -eq 'Install' -and -not $TestRoot){
    $uninstaller=@'
$ErrorActionPreference='Stop'
Add-Type -AssemblyName PresentationFramework
$root=[IO.Path]::GetFullPath((Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Programs\SLIPI CONTROL'))
if([IO.Path]::GetFullPath($PSScriptRoot) -ine $root){throw 'Unexpected uninstall location'}
$exe=Join-Path $root 'SLIPI CONTROL.exe'
if(@(Get-Process -ErrorAction SilentlyContinue | Where-Object {try{$_.Path -ieq $exe}catch{$false}}).Count){
    [Windows.MessageBox]::Show('Закройте SLIPI CONTROL и повторите удаление. / Close SLIPI CONTROL and retry.','SLIPI CONTROL') | Out-Null
    exit 1
}
$shell=New-Object -ComObject WScript.Shell
foreach($folder in @([Environment]::GetFolderPath('DesktopDirectory'),(Join-Path ([Environment]::GetFolderPath('Programs')) 'SLIPI CONTROL'))){
    $shortcut=Join-Path $folder 'SLIPI CONTROL.lnk'
    if(Test-Path -LiteralPath $shortcut){$link=$shell.CreateShortcut($shortcut);if($link.TargetPath -ieq $exe){Remove-Item -LiteralPath $shortcut -Force};[Runtime.InteropServices.Marshal]::FinalReleaseComObject($link) | Out-Null}
}
[Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell) | Out-Null
$updateRoot=Join-Path $root '.slipi-binary-updates'
if(Test-Path -LiteralPath $updateRoot){
    if((Get-Item -LiteralPath $updateRoot -Force).Attributes -band [IO.FileAttributes]::ReparsePoint){throw 'Update folder is a link'}
    Remove-Item -LiteralPath $updateRoot -Recurse -Force
}
foreach($file in @($exe,(Join-Path $root 'Uninstall.ps1'))){if(Test-Path -LiteralPath $file){Remove-Item -LiteralPath $file -Force}}
Remove-Item -LiteralPath 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\SLIPI CONTROL' -ErrorAction SilentlyContinue
if((Test-Path -LiteralPath $root) -and -not(Get-ChildItem -LiteralPath $root -Force)){Remove-Item -LiteralPath $root -Force}
[Windows.MessageBox]::Show('SLIPI CONTROL удалён. Настройки и клипы сохранены. / SLIPI CONTROL removed. Settings and clips were kept.','SLIPI CONTROL') | Out-Null
'@
    $uninstallFile=Join-Path $install 'Uninstall.ps1'
    [IO.File]::WriteAllText($uninstallFile,$uninstaller,(New-Object Text.UTF8Encoding $true))
    $registry='HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\SLIPI CONTROL'
    New-Item -Path $registry -Force | Out-Null
    $metadata=@{DisplayName='SLIPI CONTROL';DisplayVersion=[Diagnostics.FileVersionInfo]::GetVersionInfo($target).ProductVersion;Publisher='SLIPI CONTROL';InstallLocation=$install;DisplayIcon=$target+',0';UninstallString='powershell.exe -NoProfile -ExecutionPolicy Bypass -File "'+$uninstallFile+'"'}
    foreach($entry in $metadata.GetEnumerator()){New-ItemProperty -Path $registry -Name $entry.Key -Value $entry.Value -PropertyType String -Force | Out-Null}
    foreach($key in @('NoModify','NoRepair')){New-ItemProperty -Path $registry -Name $key -Value 1 -PropertyType DWord -Force | Out-Null}
}
@{installed=($Mode -eq 'Install');executable=$target;shortcut=(Join-Path $desktop 'SLIPI CONTROL.lnk')} | ConvertTo-Json -Compress
