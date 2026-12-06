<#
.SYNOPSIS
    Regenerates docs/screenshots/*.png from a throwaway OpenRGB instance.

.DESCRIPTION
    Starts OpenRGB with its own configuration folder (--config, under ProgramData so no user
    name appears in the plugin path), without hardware detection and on its own SDK port, so it
    runs next to an OpenRGB you are using and never touches its devices or settings. The plugin
    DLL from target/release (build it first) and -ExtraPlugins are loaded with placeholder
    settings; see tools/screenshots/ for the fixtures. Each shot can run UI Automation steps,
    then captures the main window or another window of the instance with PrintWindow (the
    windows may be covered). Check every PNG by eye before committing.

.EXAMPLE
    pwsh tools/screenshots.ps1
#>
[CmdletBinding()]
param(
    [string] $OpenRGB = 'C:\Program Files\OpenRGB\OpenRGB.exe',
    [string] $Out = (Join-Path $PSScriptRoot '..\docs\screenshots'),
    # More plugin DLLs to load, e.g. the kitchen-sink plugin for demo devices.
    [string[]] $ExtraPlugins = @(),
    [int] $Width = 1280,
    [int] $Height = 860,
    [int] $SdkPort = 6799
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$fixtures = Join-Path $PSScriptRoot 'screenshots'
$repo = Split-Path -Parent $PSScriptRoot

# --- what to capture (per repository) -------------------------------------------------------
$dll = 'openrgb_esphome_plugin.dll'
# No mock: one placeholder node that cannot be reached, discovery off.
$settings = '{ "EsphomePlugin": { "discovery": false, "nodes": [ { "address": "desk-strip.example.invalid", "encryption_key": "", "password": "", "enabled": true } ] } }'
$profiles = @()
$environment = @{}
$servers = @()
$prepare = $null
$shots = @(
    @{ File = 'tab-esphome.png'; Tab = 'ESPHome'; Wait = 3 }
    @{ File = 'plugin-list.png'; Tab = 'Settings'; SettingsPage = 2 }
)
# ----------------------------------------------------------------------------------------------

$source = Join-Path $repo "target\release\$dll"
if (-not (Test-Path $source)) { throw "Build first: $source is missing (cargo build --release)" }

Add-Type -AssemblyName System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type @'
using System; using System.Runtime.InteropServices; using System.Text;
public static class ShotWin {
  public delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] public static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out R r);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);
  [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] public static extern bool ScreenToClient(IntPtr h, ref PT p);
  public struct PT { public int X, Y; }
  public struct R { public int L, T, Ri, B; }
}
'@
$A = [Windows.Automation.AutomationElement]

function Get-ProcessWindow {
    # Title and Class are read inside the EnumWindows callback, which the analyzer does not follow.
    [Diagnostics.CodeAnalysis.SuppressMessageAttribute('PSReviewUnusedParameter', '')]
    param([string] $Title, [string] $Class)
    $found = New-Object Collections.ArrayList
    $cb = [ShotWin+EnumProc] {
        param($h, $l)
        $p = [uint32]0
        [void][ShotWin]::GetWindowThreadProcessId($h, [ref]$p)
        if ($p -eq $script:proc.Id -and [ShotWin]::IsWindowVisible($h)) {
            $t = New-Object Text.StringBuilder 256
            $c = New-Object Text.StringBuilder 256
            [void][ShotWin]::GetWindowText($h, $t, 256)
            [void][ShotWin]::GetClassName($h, $c, 256)
            if ((-not $Title -or $t.ToString() -eq $Title) -and (-not $Class -or $c.ToString() -eq $Class)) { [void]$found.Add($h) }
        }
        $true
    }
    [void][ShotWin]::EnumWindows($cb, [IntPtr]::Zero)
    return @($found)
}

function Wait-ProcessWindow([string] $Title, [string] $Class) {
    for ($i = 0; $i -lt 40; $i++) {
        $w = @(Get-ProcessWindow -Title $Title -Class $Class)
        if ($w.Count -gt 0) { return $w[0] }
        Start-Sleep -Milliseconds 250
    }
    throw "window '$Title$Class' did not appear"
}

function Save-Window([IntPtr] $Handle, [string] $File) {
    $r = New-Object ShotWin+R
    [void][ShotWin]::GetWindowRect($Handle, [ref]$r)
    $bmp = New-Object System.Drawing.Bitmap(($r.Ri - $r.L), ($r.B - $r.T))
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $dc = $g.GetHdc()
    [void][ShotWin]::PrintWindow($Handle, $dc, 2)
    $g.ReleaseHdc($dc)
    $g.Dispose()
    $path = Join-Path $Out $File
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $bmp.Dispose()
    Write-Output "saved $path"
}

function Close-ProcessWindow([string] $Title) {
    foreach ($h in Get-ProcessWindow -Title $Title) { [void][ShotWin]::PostMessage($h, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) }
    Start-Sleep -Milliseconds 500
}

function Find-Ui([IntPtr] $Window, [string] $Id) {
    $root = $A::FromHandle($Window)
    $all = $root.FindAll('Descendants', [Windows.Automation.Condition]::TrueCondition)
    $el = $all | Where-Object { $_.Current.AutomationId -eq $Id -or $_.Current.AutomationId -like "*.$Id" } | Select-Object -First 1
    if (-not $el) { throw "UI element '$Id' not found" }
    return $el
}

# Invokes (button), toggles (checkbox) or selects (tab, list item) an element by automation id.
function Invoke-Ui([string] $Id, [IntPtr] $Window = $script:main) {
    $el = Find-Ui $Window $Id
    $patterns = $el.GetSupportedPatterns()
    if ($patterns -contains [Windows.Automation.InvokePattern]::Pattern) {
        $el.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    }
    elseif ($patterns -contains [Windows.Automation.TogglePattern]::Pattern) {
        $el.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Toggle()
    }
    else {
        $el.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Select()
    }
    Start-Sleep -Milliseconds 700
}

# Selects a main tab by name, or a Settings page by index.
function Select-Tab([string] $Name, [int] $SettingsPage = -1) {
    $root = $A::FromHandle($script:main)
    $tabs = @($root.FindAll('Descendants', (New-Object Windows.Automation.PropertyCondition($A::ControlTypeProperty, [Windows.Automation.ControlType]::TabItem))))
    $tab = $tabs | Where-Object { $_.Current.AutomationId -like '*MainTabBar.qt_tabwidget_tabbar' -and $_.Current.Name -eq $Name } | Select-Object -First 1
    if (-not $tab) { throw "tab '$Name' not found" }
    $tab.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Select()
    Start-Sleep -Milliseconds 700
    if ($SettingsPage -ge 0) {
        $pages = @($root.FindAll('Descendants', (New-Object Windows.Automation.PropertyCondition($A::ControlTypeProperty, [Windows.Automation.ControlType]::TabItem))) |
            Where-Object { $_.Current.AutomationId -like '*SettingsTabBar.qt_tabwidget_tabbar' } | Sort-Object { $_.Current.BoundingRectangle.Y })
        $pages[$SettingsPage].GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Select()
        Start-Sleep -Milliseconds 700
    }
}

# Selects an effect page by clicking its row in the effect list (row id e<n>.row).
function Select-Page([int] $Index) {
    $el = Find-Ui $script:main "e$Index.row"
    $r = $el.Current.BoundingRectangle
    $pt = New-Object ShotWin+PT
    $pt.X = [int]($r.X + 8); $pt.Y = [int]($r.Y + $r.Height / 2)
    # Always the instance's own window (never whatever is on screen at that point).
    $hwnd = $script:main
    [void][ShotWin]::ScreenToClient($hwnd, [ref]$pt)
    $l = [IntPtr](($pt.Y -shl 16) -bor ($pt.X -band 0xFFFF))
    [void][ShotWin]::PostMessage($hwnd, 0x0201, [IntPtr]1, $l)
    [void][ShotWin]::PostMessage($hwnd, 0x0202, [IntPtr]0, $l)
    Start-Sleep -Milliseconds 800
}
# Clicks a menu item (by name) in the open popup menu of the instance.
function Invoke-MenuItem([string] $Name) {
    $menu = Wait-ProcessWindow -Class 'Qt683QWindowPopupSaveBits'
    if (-not $menu) { throw 'no menu open' }
    $item = $A::FromHandle($menu).FindFirst('Descendants', (New-Object Windows.Automation.PropertyCondition($A::NameProperty, $Name)))
    if (-not $item) { throw "menu item '$Name' not found" }
    $item.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    Start-Sleep -Milliseconds 700
}

$config = Join-Path $env:ProgramData 'openrgb-shots'
# A screenshot instance left over from an aborted run (only that one: matched by its --config).
Get-CimInstance Win32_Process -Filter "Name = 'OpenRGB.exe'" |
    Where-Object { $_.CommandLine -like "*--config*$config*" } |
    ForEach-Object { Stop-Process -Id $_.ProcessId -Force; Start-Sleep -Seconds 1 }
if (Test-Path -LiteralPath $config) { Remove-Item -LiteralPath $config -Recurse -Force }
New-Item -ItemType Directory -Path (Join-Path $config 'plugins'), (Join-Path $config 'profiles') | Out-Null
Copy-Item -LiteralPath $source -Destination (Join-Path $config 'plugins')
foreach ($extra in $ExtraPlugins) { Copy-Item -LiteralPath $extra -Destination (Join-Path $config 'plugins') }
$settings | Set-Content -LiteralPath (Join-Path $config 'OpenRGB.json') -Encoding utf8
foreach ($p in $profiles) { Copy-Item -LiteralPath (Join-Path $fixtures $p) -Destination (Join-Path $config 'profiles') }
foreach ($k in $environment.Keys) { [Environment]::SetEnvironmentVariable($k, $environment[$k], 'Process') }

$helpers = @()
$script:proc = $null
try {
    foreach ($h in $servers) { $helpers += Start-Process -FilePath 'pwsh' -ArgumentList '-NoProfile', '-File', (Join-Path $fixtures $h) -PassThru -WindowStyle Hidden }
    $script:proc = Start-Process -FilePath $OpenRGB -WorkingDirectory (Split-Path -Parent $OpenRGB) -PassThru `
        -ArgumentList '--config', "`"$config`"", '--nodetect', '--noautoconnect', '--server-port', "$SdkPort", '--gui'
    $script:main = Wait-ProcessWindow -Title 'OpenRGB' -Class 'Qt683QWindowIcon'
    Start-Sleep -Seconds 3
    [void][ShotWin]::MoveWindow($script:main, 40, 40, $Width, $Height, $true)
    New-Item -ItemType Directory -Force -Path $Out | Out-Null
    if ($prepare) { & $prepare }
    foreach ($shot in $shots) {
        if ($shot.ContainsKey('Tab')) {
            $page = if ($shot.ContainsKey('SettingsPage')) { $shot.SettingsPage } else { -1 }
            Select-Tab -Name $shot.Tab -SettingsPage $page
        }
        if ($shot.ContainsKey('Do')) { & $shot.Do }
        if ($shot.ContainsKey('Wait')) { Start-Sleep -Seconds $shot.Wait }
        $target = $script:main
        if ($shot.ContainsKey('Window')) {
            if ($shot.Window -eq '?') {
                # Any new dialog: the first visible window that is not the main one.
                Start-Sleep -Seconds 1
                $target = @(Get-ProcessWindow -Class 'Qt683QWindowIcon' | Where-Object { $_ -ne $script:main })[0]
            }
            else { $target = Wait-ProcessWindow -Title $shot.Window }
        }
        if ($shot.ContainsKey('Menu')) { $target = Wait-ProcessWindow -Class 'Qt683QWindowPopupSaveBits' }
        Save-Window -Handle $target -File $shot.File
        if ($shot.ContainsKey('Window')) { [void][ShotWin]::PostMessage($target, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero); Start-Sleep -Milliseconds 500 }
        if ($shot.ContainsKey('After')) { & $shot.After }
    }
}
finally {
    if ($script:proc -and -not $script:proc.HasExited) {
        [void]$script:proc.CloseMainWindow()
        if (-not $script:proc.WaitForExit(5000)) { Stop-Process -Id $script:proc.Id -Force }
    }
    foreach ($h in $helpers) { if (-not $h.HasExited) { Stop-Process -Id $h.Id -Force } }
    Start-Sleep -Seconds 1
    Remove-Item -LiteralPath $config -Recurse -Force -ErrorAction SilentlyContinue
}
