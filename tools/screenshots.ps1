<#
.SYNOPSIS
    Regenerates docs/screenshots/*.png from a throwaway OpenRGB instance.

.DESCRIPTION
    Starts OpenRGB with its own temporary configuration (--config), without hardware detection
    and on its own SDK port, so it runs next to an OpenRGB you are using and never touches its
    devices or settings. The plugin DLL from target/release (build it first) and the plugins in
    -ExtraPlugins are loaded with placeholder settings (example.invalid hosts, fake tokens). Each
    shot selects a tab (and optionally a page) through UI Automation and captures the window with
    PrintWindow, so the window may be covered. Check every PNG by eye before committing.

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
    [int] $Height = 860
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

# --- what to capture (per repository) -------------------------------------------------------
$dll = 'openrgb_esphome_plugin.dll'
# Each shot: File, Tab (main tab name), optional SettingsPage (index in Settings), optional
# SubTab (index of a tab inside the plugin tab), optional Wait (seconds).
$shots = @(
    @{ File = 'tab-esphome.png'; Tab = 'ESPHome'; Wait = 3 }
    @{ File = 'plugin-list.png'; Tab = 'Settings'; SettingsPage = 2 }
)
# ----------------------------------------------------------------------------------------------

$repo = Split-Path -Parent $PSScriptRoot
$source = Join-Path $repo "target\release\$dll"
if (-not (Test-Path $source)) { throw "Build first: $source is missing (cargo build --release)" }

Add-Type -AssemblyName System.Drawing, UIAutomationClient, UIAutomationTypes
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class ShotWin {
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out R r);
  [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);
  public struct R { public int L, T, Ri, B; }
}
'@

# Outside the user profile: the plugin list shows the DLL path, which must not name the user.
$config = Join-Path $env:ProgramData 'openrgb-shots'
if (Test-Path -LiteralPath $config) { Remove-Item -LiteralPath $config -Recurse -Force }
New-Item -ItemType Directory -Path (Join-Path $config 'plugins') | Out-Null
Copy-Item -LiteralPath $source -Destination (Join-Path $config 'plugins')
foreach ($extra in $ExtraPlugins) { Copy-Item -LiteralPath $extra -Destination (Join-Path $config 'plugins') }
# Placeholder settings for the Rust plugins: nothing here points at a real network.
@'
{
  "HassPlugin": { "server_url": "http://homeassistant.example.invalid:8123", "access_token": "placeholder-token" },
  "MusicAssistantPlugin": { "server_url": "http://music-assistant.example.invalid:8095", "token": "placeholder-token" },
  "EsphomePlugin": { "discovery": false, "nodes": [ { "address": "desk-strip.example.invalid", "encryption_key": "", "password": "", "enabled": true } ] }
}
'@ | Set-Content -LiteralPath (Join-Path $config 'OpenRGB.json') -Encoding utf8

$proc = Start-Process -FilePath $OpenRGB -WorkingDirectory (Split-Path -Parent $OpenRGB) -PassThru `
    -ArgumentList '--config', "`"$config`"", '--nodetect', '--noautoconnect', '--server-port', '6799', '--gui'
try {
    $A = [Windows.Automation.AutomationElement]
    $win = $null
    for ($i = 0; $i -lt 60 -and -not $win; $i++) {
        Start-Sleep -Milliseconds 500
        $win = $A::RootElement.FindFirst('Children', (New-Object Windows.Automation.PropertyCondition($A::ProcessIdProperty, $proc.Id)))
    }
    if (-not $win) { throw 'OpenRGB window did not appear' }
    Start-Sleep -Seconds 3
    $hwnd = [IntPtr]$win.Current.NativeWindowHandle
    [void][ShotWin]::MoveWindow($hwnd, 40, 40, $Width, $Height, $true)
    New-Item -ItemType Directory -Force -Path $Out | Out-Null

    function Select-Tab($root, [string] $idSuffix, [scriptblock] $pick) {
        $tabs = @($root.FindAll('Descendants', (New-Object Windows.Automation.PropertyCondition($A::ControlTypeProperty, [Windows.Automation.ControlType]::TabItem))) |
            Where-Object { $_.Current.AutomationId -like "*$idSuffix" -and -not $_.Current.IsOffscreen })
        $tab = & $pick $tabs
        if (-not $tab) { throw "tab not found ($idSuffix)" }
        $tab.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Select()
        Start-Sleep -Milliseconds 700
    }

    foreach ($shot in $shots) {
        $name = $shot.Tab
        Select-Tab -root $win -idSuffix 'MainTabBar.qt_tabwidget_tabbar' -pick { param($t) $t | Where-Object { $_.Current.Name -eq $name } | Select-Object -First 1 }
        if ($shot.ContainsKey('SettingsPage')) {
            $page = $shot.SettingsPage
            Select-Tab -root $win -idSuffix 'SettingsTabBar.qt_tabwidget_tabbar' -pick { param($t) @($t | Sort-Object { $_.Current.BoundingRectangle.Y })[$page] }
        }
        if ($shot.ContainsKey('SubTab')) {
            $sub = $shot.SubTab
            Select-Tab -root $win -idSuffix '.tabs.qt_tabwidget_tabbar' -pick { param($t) @($t)[$sub] }
        }
        if ($shot.ContainsKey('Wait')) { Start-Sleep -Seconds $shot.Wait }
        $r = New-Object ShotWin+R
        [void][ShotWin]::GetWindowRect($hwnd, [ref]$r)
        $bmp = New-Object System.Drawing.Bitmap(($r.Ri - $r.L), ($r.B - $r.T))
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        $dc = $g.GetHdc()
        [void][ShotWin]::PrintWindow($hwnd, $dc, 2)
        $g.ReleaseHdc($dc)
        $g.Dispose()
        $file = Join-Path $Out $shot.File
        $bmp.Save($file, [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Dispose()
        Write-Output "saved $file"
    }
}
finally {
    if (-not $proc.HasExited) {
        [void]$proc.CloseMainWindow()
        if (-not $proc.WaitForExit(5000)) { Stop-Process -Id $proc.Id -Force }
    }
    Start-Sleep -Seconds 1
    Remove-Item -LiteralPath $config -Recurse -Force -ErrorAction SilentlyContinue
}
