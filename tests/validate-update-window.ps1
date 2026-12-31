$ErrorActionPreference = 'Stop'
$file = Join-Path $PSScriptRoot '..\scripts\update-window.ps1'
$source = Get-Content -LiteralPath $file -Raw -Encoding UTF8
$marker = '(?s)\[xml\]\$xaml = @''\r?\n(.*?)\r?\n''@'
$match = [regex]::Match($source,$marker)
if (-not $match.Success) { throw 'Updater XAML not found' }
Add-Type -AssemblyName PresentationFramework
[xml]$xaml = $match.Groups[1].Value
$window = [Windows.Markup.XamlReader]::Load((New-Object System.Xml.XmlNodeReader $xaml))
foreach ($name in @('Heading','Subtitle','Phase','Progress','Details','Close','Log')) {
    if (-not $window.FindName($name)) { throw "Missing updater control: $name" }
}
$labels = Get-Content -LiteralPath (Join-Path $PSScriptRoot '..\scripts\update-ui.json') -Raw -Encoding UTF8 | ConvertFrom-Json
foreach ($language in @('ru','en')) {
    foreach ($key in @('title','waiting','applying','dependencies','frontend','native','opening','restoring','complete','failed')) {
        if (-not $labels.$language.$key) { throw "Missing updater text: $language/$key" }
    }
}
$window.Close()
Write-Output 'Updater WPF XAML and translations: OK (window not shown)'
