param(
    [ValidateSet('Check','Prepare','Apply')][string]$Mode,
    [string]$Root, [string]$Repository, [string]$CurrentVersion, [string]$Version,
    [int]$ParentPid, [string]$Executable, [string]$Transaction
)
$ErrorActionPreference='Stop'
[Console]::OutputEncoding=(New-Object Text.UTF8Encoding $false)
[Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12

function Assert-Version([string]$Value) {
    if ($Value -notmatch '^\d{1,6}\.\d{1,6}\.\d{1,6}$') { throw 'Invalid release version' }
}
function Get-UpdatesRoot([string]$InstallRoot) {
    if (-not [IO.Path]::IsPathRooted($InstallRoot)) { throw 'The application folder must be absolute' }
    $directory=Join-Path ([IO.Path]::GetFullPath($InstallRoot)) '.slipi-binary-updates'
    if ((Test-Path -LiteralPath $directory) -and ((Get-Item -LiteralPath $directory -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Update folder cannot be a link' }
    [IO.Directory]::CreateDirectory($directory) | Out-Null
    return $directory
}
function Get-Transaction([string]$InstallRoot,[string]$Id) {
    if ($Id -notmatch '^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$') { throw 'Invalid update transaction' }
    $directory=Join-Path (Get-UpdatesRoot $InstallRoot) $Id
    if (-not (Test-Path -LiteralPath $directory -PathType Container) -or ((Get-Item -LiteralPath $directory -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) { throw 'Invalid update transaction directory' }
    return $directory
}
function Read-Json([string]$File) { return Get-Content -LiteralPath $File -Raw -Encoding UTF8 | ConvertFrom-Json }
function Get-Sha256([string]$File) {
    # Use .NET directly: WebView/launcher environments may carry a PSModulePath
    # that prevents Windows PowerShell from finding Get-FileHash.
    $stream=[IO.File]::OpenRead($File)
    $algorithm=[Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($algorithm.ComputeHash($stream)).Replace('-','') }
    finally { $algorithm.Dispose();$stream.Dispose() }
}
function Write-Json([string]$File,$Value) {
    $temporary=$File+'.tmp'
    [IO.File]::WriteAllText($temporary,($Value | ConvertTo-Json -Depth 12 -Compress),(New-Object Text.UTF8Encoding $false))
    if (Test-Path -LiteralPath $File) { [IO.File]::Replace($temporary,$File,[NullString]::Value) } else { [IO.File]::Move($temporary,$File) }
}
function Download-Bytes([string]$Url,[long]$Limit) {
    Add-Type -AssemblyName System.Net.Http
    $handler=New-Object Net.Http.HttpClientHandler
    $client=New-Object Net.Http.HttpClient($handler)
    $client.Timeout=[TimeSpan]::FromMinutes(5); $client.MaxResponseContentBufferSize=$Limit
    $client.DefaultRequestHeaders.UserAgent.ParseAdd('SLIPI-CONTROL-Updater')
    try { return ,$client.GetByteArrayAsync($Url).GetAwaiter().GetResult() } finally { $client.Dispose();$handler.Dispose() }
}
function Get-Release([string]$Repo,[string]$Installed) {
    if ($Repo -notmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$') { throw 'Invalid GitHub repository' }
    Assert-Version $Installed
    $release=[Text.Encoding]::UTF8.GetString((Download-Bytes "https://api.github.com/repos/$Repo/releases/latest" 1048576)) | ConvertFrom-Json
    if ($release.draft -or $release.prerelease -or $release.tag_name -notmatch '^v(\d{1,6}\.\d{1,6}\.\d{1,6})$') { throw 'Invalid stable release' }
    $remoteVersion=$Matches[1]
    if ([version]$remoteVersion -le [version]$Installed) { return @{available=$false;version=$Installed} }
    $asset=@($release.assets | Where-Object name -CEQ 'latest-windows.json')
    if ($asset.Count -ne 1) { throw 'The release has no Windows update package' }
    $url="https://github.com/$Repo/releases/download/v$remoteVersion/latest-windows.json"
    if ($asset[0].browser_download_url -cne $url) { throw 'Unexpected Windows manifest URL' }
    $manifest=[Text.Encoding]::UTF8.GetString((Download-Bytes $url 1048576)) | ConvertFrom-Json
    Assert-Manifest $manifest $Repo $remoteVersion
    return @{available=$true;version=$remoteVersion;manifest=$manifest}
}
function Assert-Manifest($Manifest,[string]$Repo,[string]$Expected) {
    Assert-Version $Expected
    $name="SLIPI_CONTROL-$Expected-windows-x64.zip"
    if ($Manifest.schema -ne 1 -or $Manifest.repository -cne $Repo -or $Manifest.version -cne $Expected -or $Manifest.platform -cne 'windows-x64' -or $Manifest.archive.name -cne $name -or $Manifest.archive.url -cne "https://github.com/$Repo/releases/download/v$Expected/$name") { throw 'Invalid Windows manifest' }
    foreach ($record in @($Manifest.archive,$Manifest.executable)) {
        if ($record.sha256 -notmatch '^[a-fA-F0-9]{64}$' -or $record.size -isnot [ValueType] -or $record.size -le 0 -or $record.size -gt 268435456) { throw 'Invalid Windows manifest hash or size' }
    }
    if ($Manifest.executable.name -cne 'SLIPI_CONTROL.exe') { throw 'Invalid executable name' }
}
function Assert-File([string]$File,$Record) {
    if ((Get-Item -LiteralPath $File).Length -ne $Record.size -or (Get-Sha256 $File) -ine $Record.sha256) { throw 'Downloaded update failed SHA-256 verification' }
}
function Expand-Binary([string]$Zip,[string]$Output,$Manifest) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive=[IO.Compression.ZipFile]::OpenRead($Zip)
    try {
        $entries=@($archive.Entries)
        if ($entries.Count -ne 1 -or $entries[0].FullName -cne 'SLIPI_CONTROL/SLIPI_CONTROL.exe' -or $entries[0].Length -ne $Manifest.executable.size -or (($entries[0].ExternalAttributes -shr 16) -band 61440) -eq 40960) { throw 'Unexpected files in Windows ZIP' }
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entries[0],$Output,$false)
    } finally { $archive.Dispose() }
    Assert-File $Output $Manifest.executable
    $stream=[IO.File]::OpenRead($Output)
    try { if ($stream.ReadByte() -ne 77 -or $stream.ReadByte() -ne 90) { throw 'Windows package does not contain an EXE' } } finally { $stream.Dispose() }
}
function Prepare-Update {
    Assert-Version $Version
    $release=Get-Release $Repository $CurrentVersion
    if (-not $release.available -or $release.version -cne $Version) { throw 'The approved release changed. Check again.' }
    $installRoot=[IO.Path]::GetFullPath($Root).TrimEnd('\')
    $exe=[IO.Path]::GetFullPath($Executable)
    if ([IO.Path]::GetDirectoryName($exe) -ine $installRoot -or [IO.Path]::GetExtension($exe) -ine '.exe') { throw 'Invalid installed executable' }
    $updates=Get-UpdatesRoot $installRoot
    $lock=[IO.File]::Open((Join-Path $updates 'update.lock'),'OpenOrCreate','ReadWrite','None')
    try {
        $id=[guid]::NewGuid().ToString(); $directory=Join-Path $updates $id
        [IO.Directory]::CreateDirectory($directory) | Out-Null
        $zip=Join-Path $directory 'update.zip'
        [IO.File]::WriteAllBytes($zip,(Download-Bytes $release.manifest.archive.url 268435456))
        Assert-File $zip $release.manifest.archive
        Expand-Binary $zip (Join-Path $directory 'new.exe') $release.manifest
        $original=@{sha256=(Get-Sha256 $exe);size=(Get-Item -LiteralPath $exe).Length}
        Write-Json (Join-Path $directory 'prepared.json') @{schema=1;root=$installRoot;executable=$exe;parentPid=$ParentPid;currentVersion=$CurrentVersion;repository=$Repository;manifest=$release.manifest;original=$original;arguments=@((ConvertFrom-Json -InputObject $env:SLIPI_UPDATE_ARGS))}
        return @{prepared=$true;transaction=$id;version=$Version}
    } finally { $lock.Dispose() }
}
function Quote-Argument([string]$Value) {
    if ($Value -ne '' -and $Value -notmatch '[\s"]') { return $Value }
    $escaped=[regex]::Replace($Value,'(\\*)"','$1$1\"')
    return '"'+[regex]::Replace($escaped,'(\\+)$','$1$1')+'"'
}
function Start-Application([string]$File,[object[]]$Arguments) {
    $info=New-Object Diagnostics.ProcessStartInfo
    $info.FileName=$File; $info.Arguments=(@($Arguments | ForEach-Object { Quote-Argument ([string]$_) }) -join ' ')
    $info.WorkingDirectory=[IO.Path]::GetDirectoryName($File); $info.UseShellExecute=$false
    return [Diagnostics.Process]::Start($info)
}
function Test-Alive([int]$ProcessId) { try { $process=[Diagnostics.Process]::GetProcessById($ProcessId);$process.Dispose();return $true } catch [ArgumentException] { return $false } }
function Set-Phase([string]$Directory,[string]$Phase,[string]$Detail='') { Write-Json (Join-Path $Directory 'status.json') @{phase=$Phase;detail=$Detail} }
function Apply-Update {
    $directory=Get-Transaction $Root $Transaction
    $data=Read-Json (Join-Path $directory 'prepared.json')
    $installRoot=[IO.Path]::GetFullPath($Root).TrimEnd('\')
    if ($data.schema -ne 1 -or $data.root -ine $installRoot -or [IO.Path]::GetDirectoryName($data.executable) -ine $installRoot -or $data.parentPid -lt 1) { throw 'Invalid prepared update' }
    Assert-Manifest $data.manifest $data.repository $data.manifest.version
    $updates=Get-UpdatesRoot $installRoot
    $lock=[IO.File]::Open((Join-Path $updates 'update.lock'),'OpenOrCreate','ReadWrite','None')
    $replaced=$false; $closed=$false; $child=$null
    $temporary=$data.executable+'.slipi-update-'+$Transaction
    $backup=Join-Path $directory 'previous.exe'; $ready=Join-Path $directory 'app-ready.json'
    try {
        Set-Phase $directory 'waiting'
        $deadline=[DateTime]::UtcNow.AddSeconds(120)
        while (Test-Alive $data.parentPid) {
            if (Test-Path -LiteralPath (Join-Path $directory 'cancel')) { throw 'Update cancelled before application shutdown' }
            if ([DateTime]::UtcNow -ge $deadline) { throw 'The application did not close. No files were replaced.' }
            Start-Sleep -Milliseconds 150
        }
        $closed=$true
        Assert-File (Join-Path $directory 'new.exe') $data.manifest.executable
        Assert-File $data.executable $data.original
        Set-Phase $directory 'applying'
        [IO.File]::Copy((Join-Path $directory 'new.exe'),$temporary,$false)
        [IO.File]::Replace($temporary,$data.executable,$backup,$true); $replaced=$true
        Set-Phase $directory 'opening'
        $child=Start-Application $data.executable (@($data.arguments)+@('--update-ready',$ready))
        $deadline=[DateTime]::UtcNow.AddSeconds(60)
        while ([DateTime]::UtcNow -lt $deadline) {
            if (Test-Path -LiteralPath $ready) {
                try { $value=Read-Json $ready; if ($value.pid -eq $child.Id -and $value.version -ceq $data.manifest.version) { Set-Phase $directory 'complete';return } } catch { }
            }
            if ($child.HasExited) { throw 'The new application closed before its interface was ready' }
            Start-Sleep -Milliseconds 150
        }
        throw 'The new application interface did not become ready within 60 seconds'
    } catch {
        $failure=$_.Exception.Message
        try {
            if ($child -and -not $child.HasExited) { $child.Kill();if (-not $child.WaitForExit(10000)) { throw 'The unresponsive application could not be stopped' } }
            if ($replaced) { Set-Phase $directory 'restoring';[IO.File]::Copy($backup,$data.executable,$true) }
            if ($closed) { $reopened=Start-Application $data.executable @($data.arguments);$reopened.Dispose() }
        } catch { $failure+="`nRecovery: $($_.Exception.Message)" }
        Set-Phase $directory 'failed' $failure
        throw $failure
    } finally {
        if ($child) { $child.Dispose() };$lock.Dispose()
        if (Test-Path -LiteralPath $temporary) { Remove-Item -LiteralPath $temporary -Force }
    }
}
if ($MyInvocation.InvocationName -ne '.') {
    try {
        switch ($Mode) {
            'Check' { $release=Get-Release $Repository $CurrentVersion;@{available=$release.available;version=$release.version} | ConvertTo-Json -Compress }
            'Prepare' { Prepare-Update | ConvertTo-Json -Compress }
            'Apply' { Apply-Update }
        }
    } catch { [Console]::Error.WriteLine($_.Exception.Message);exit 1 }
}
