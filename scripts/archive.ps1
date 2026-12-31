param(
    [Parameter(Mandatory=$true)][ValidateSet('Create','Extract')][string]$Mode,
    [Parameter(Mandatory=$true)][string]$Source,
    [Parameter(Mandatory=$true)][string]$Destination
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
if ($Mode -eq 'Create') {
    $sourceRoot = [IO.Path]::GetFullPath($Source).TrimEnd('\') + '\'
    $archive = [IO.Compression.ZipFile]::Open($Destination, 'Create')
    try {
        foreach ($file in [IO.Directory]::GetFiles($sourceRoot, '*', 'AllDirectories')) {
            $entryName = 'SLIPI_CONTROL/' + $file.Substring($sourceRoot.Length).Replace('\','/')
            [IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $file, $entryName, 'Optimal') | Out-Null
        }
    } finally { $archive.Dispose() }
    exit 0
}
$destinationRoot = [IO.Path]::GetFullPath($Destination).TrimEnd('\') + '\'
if (Test-Path -LiteralPath $destinationRoot) { throw 'Extraction destination must be new' }
$archive = [IO.Compression.ZipFile]::OpenRead($Source)
try {
    $seen = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
    [long]$total = 0
    if ($archive.Entries.Count -gt 15000) { throw 'Too many ZIP entries' }
    foreach ($entry in $archive.Entries) {
        $name = $entry.FullName.TrimEnd('/')
        $parts = $name.Split('/')
        if ($parts[0] -cne 'SLIPI_CONTROL' -or $name.Contains('\') -or $name.Contains(':') -or $name.StartsWith('/')) { throw "Invalid ZIP path: $name" }
        foreach ($part in $parts) {
            if ($part -eq '' -or $part -eq '.' -or $part -eq '..' -or $part -match '[. ]$|[<>"|?*\x00-\x1f]' -or $part -match '^(CON|PRN|AUX|NUL|COM[1-9]|LPT[1-9])(\.|$)') { throw "Invalid ZIP segment: $name" }
        }
        if (-not $seen.Add($name)) { throw "Duplicate ZIP path: $name" }
        $unixKind = ($entry.ExternalAttributes -shr 16) -band 61440
        if ($unixKind -eq 40960) { throw 'Symbolic links are not allowed' }
        $total += $entry.Length
        if ($total -gt 1073741824 -or $entry.Length -gt 67108864) { throw 'ZIP exceeds extraction limits' }
        $targetPath = [IO.Path]::GetFullPath((Join-Path $destinationRoot $name))
        if (-not $targetPath.StartsWith($destinationRoot, [StringComparison]::OrdinalIgnoreCase)) { throw 'ZIP path escapes destination' }
    }
    # Nothing is written until the complete entry list has been checked.
    [IO.Directory]::CreateDirectory($destinationRoot) | Out-Null
    foreach ($entry in $archive.Entries) {
        $targetPath = Join-Path $destinationRoot $entry.FullName
        if ($entry.FullName.EndsWith('/')) { [IO.Directory]::CreateDirectory($targetPath) | Out-Null; continue }
        [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($targetPath)) | Out-Null
        [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $targetPath, $false)
    }
} finally { $archive.Dispose() }
