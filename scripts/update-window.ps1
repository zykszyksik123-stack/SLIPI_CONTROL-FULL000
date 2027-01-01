param(
    [Parameter(Mandatory=$true)][string]$ProjectRoot,
    [Parameter(Mandatory=$true)][string]$Transaction,
    [Parameter(Mandatory=$true)][int]$ParentPid,
    [Parameter(Mandatory=$true)][string]$Executable,
    [ValidateSet('ru','en')][string]$Language = 'ru',
    [switch]$Binary
)
$ErrorActionPreference = 'Stop'
$updateFolder=if($Binary){'.slipi-binary-updates\'}else{'.slipi-updates\'}
$transactionRoot = [IO.Path]::GetFullPath((Join-Path $ProjectRoot ($updateFolder + $Transaction)))
if ($Transaction -notmatch '^[a-f0-9]{8}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{4}-[a-f0-9]{12}$') { throw 'Invalid transaction' }
if ([IO.Path]::GetFullPath($PSScriptRoot) -ine (Join-Path $transactionRoot 'bootstrap')) { throw 'Invalid updater location' }
$labels = (Get-Content -LiteralPath (Join-Path $PSScriptRoot 'update-ui.json') -Raw -Encoding UTF8 | ConvertFrom-Json).$Language
Add-Type -AssemblyName PresentationFramework
[xml]$xaml = @'
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" Width="610" Height="420" WindowStartupLocation="CenterScreen" ResizeMode="NoResize" WindowStyle="None" AllowsTransparency="True" Background="Transparent">
  <Border Background="#100C18" BorderBrush="#533371" BorderThickness="1" CornerRadius="20" Padding="30">
    <Grid>
      <Grid.RowDefinitions><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="Auto"/><RowDefinition Height="*"/><RowDefinition Height="Auto"/></Grid.RowDefinitions>
      <TextBlock Text="SLIPI CONTROL" Foreground="#BF95FF" FontSize="12" FontWeight="SemiBold" Margin="0,0,0,20"/>
      <StackPanel Grid.Row="1"><TextBlock x:Name="Heading" FontSize="25" FontWeight="Bold" Foreground="#F3EDF9"/><TextBlock x:Name="Subtitle" Foreground="#A79BAF" FontSize="13" Margin="0,10,0,23"/></StackPanel>
      <TextBlock x:Name="Phase" Grid.Row="2" FontSize="16" Foreground="#F3EDF9" Margin="0,0,0,15"/>
      <ProgressBar x:Name="Progress" Grid.Row="3" Height="5" IsIndeterminate="True" Foreground="#AC72FF" Background="#281D36" BorderThickness="0"/>
      <TextBox x:Name="Details" Grid.Row="4" IsReadOnly="True" TextWrapping="Wrap" VerticalScrollBarVisibility="Auto" Background="Transparent" Foreground="#C2B4CF" BorderThickness="0" FontSize="12" Margin="0,16,0,12"/>
      <StackPanel Grid.Row="5" Orientation="Horizontal" HorizontalAlignment="Right"><Button x:Name="Log" Visibility="Collapsed" Padding="16,8" Margin="0,0,10,0" Background="#291D3C" Foreground="#EADAFB"/><Button x:Name="Close" Visibility="Collapsed" Padding="16,8" Background="#7B36CE" Foreground="White"/></StackPanel>
    </Grid>
  </Border>
</Window>
'@
$window = [Windows.Markup.XamlReader]::Load((New-Object System.Xml.XmlNodeReader $xaml))
$heading=$window.FindName('Heading'); $subtitle=$window.FindName('Subtitle'); $phase=$window.FindName('Phase')
$details=$window.FindName('Details'); $progress=$window.FindName('Progress'); $close=$window.FindName('Close'); $log=$window.FindName('Log')
$window.Title=$labels.title; $heading.Text=$labels.title; $subtitle.Text=$labels.subtitle; $phase.Text=$labels.waiting; $details.Text=$labels.hint
$close.Content=$labels.close; $log.Content=$labels.log
$script:terminal=$false; $script:ready=$false; $script:worker=$null; $script:cancelRequested=$false
$window.Add_MouseLeftButtonDown({try {$window.DragMove()} catch {}})
$window.Add_Closing({param($sender,$event) if(-not $script:terminal){$event.Cancel=$true}})
$close.Add_Click({$window.Close()})
$log.Add_Click({
    $logFile=Join-Path $transactionRoot 'update.log'
    if(Test-Path -LiteralPath $logFile) {
        $info=New-Object Diagnostics.ProcessStartInfo
        $info.FileName='notepad.exe'; $info.Arguments='"'+$logFile+'"'; $info.UseShellExecute=$false
        [Diagnostics.Process]::Start($info) | Out-Null
    }
})
$window.Add_ContentRendered({
    try {
        $info=New-Object Diagnostics.ProcessStartInfo
        if($Binary) {
            $info.FileName='powershell.exe'
            $info.Arguments='-NoProfile -ExecutionPolicy Bypass -File "'+(Join-Path $PSScriptRoot 'binary-update.ps1')+'" -Mode Apply -Root "'+$ProjectRoot+'" -Transaction '+$Transaction
        } else {
            $info.FileName='node.exe'; $info.Arguments='"'+(Join-Path $PSScriptRoot 'update-runner.mjs')+'"'
        }
        $info.WorkingDirectory=$ProjectRoot; $info.UseShellExecute=$false; $info.CreateNoWindow=$true
        $info.EnvironmentVariables['SLIPI_UPDATE_ROOT']=$ProjectRoot
        $info.EnvironmentVariables['SLIPI_UPDATE_TRANSACTION']=$Transaction
        $info.EnvironmentVariables['SLIPI_UPDATE_PARENT_PID']=$ParentPid.ToString()
        $info.EnvironmentVariables['SLIPI_UPDATE_EXECUTABLE']=$Executable
        $script:worker=[Diagnostics.Process]::Start($info)
    } catch {
        $script:terminal=$true; $phase.Text=$labels.failed; $details.Text=$_.Exception.Message; $progress.IsIndeterminate=$false; $close.Visibility='Visible'
    }
})
$timer=New-Object Windows.Threading.DispatcherTimer
$timer.Interval=[TimeSpan]::FromMilliseconds(250)
$timer.Add_Tick({
    try {
        $statusFile=Join-Path $transactionRoot 'status.json'
        if(Test-Path -LiteralPath $statusFile) {
            $status=Get-Content -LiteralPath $statusFile -Raw -Encoding UTF8 | ConvertFrom-Json
            if($labels.($status.phase)) {$phase.Text=$labels.($status.phase)}
            if($status.phase -eq 'waiting' -and -not $script:ready) {
                [IO.File]::WriteAllText((Join-Path $transactionRoot 'runner-ready'),$Transaction)
                $script:ready=$true
            }
            if($status.phase -eq 'complete') {$script:terminal=$true; $timer.Stop(); $window.Close(); return}
            if($status.phase -eq 'failed') {
                $script:terminal=$true; $details.Text=$status.detail; $progress.IsIndeterminate=$false; $close.Visibility='Visible'; $log.Visibility='Visible'; $timer.Stop()
            }
        }
        if($script:worker -and $script:worker.HasExited -and -not $script:terminal) {
            $script:terminal=$true; $phase.Text=$labels.failed; $progress.IsIndeterminate=$false; $close.Visibility='Visible'; $log.Visibility='Visible'; $timer.Stop()
        }
    } catch { # Atomic status replacement can race a single timer tick; read again.
    }
})
$timer.Start()
try {$window.ShowDialog() | Out-Null} finally {$timer.Stop()}
