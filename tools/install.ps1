# Installs ESPHome Rust Plugin into OpenRGB's plugins folder from the latest GitHub release.
#
#   irm https://raw.githubusercontent.com/Bluscream/openrgb-esphome-plugin-rs/main/tools/install.ps1 | iex
#   pwsh tools/install.ps1 [-PluginsDir <dir>] [-Yes | -NoRestart]
#
# Works in Windows PowerShell 5.1 and PowerShell 7. No administrator rights needed.
#   -PluginsDir / $env:OPENRGB_PLUGINS_DIR   install somewhere else than OpenRGB's own folder
#   -Yes        / $env:OPENRGB_RESTART=yes   restart a running OpenRGB without asking
#   -NoRestart  / $env:OPENRGB_RESTART=no    never restart, never ask
# Without either, an interactive session is asked (default No); a non-interactive one only warns.
[CmdletBinding()]
param(
    [string] $PluginsDir = $env:OPENRGB_PLUGINS_DIR,
    [switch] $Yes,
    [switch] $NoRestart
)

# Handed to the script block below, which keeps its variables out of an `iex` caller's session.
$options = @{ PluginsDir = $PluginsDir; Yes = $Yes.IsPresent; NoRestart = $NoRestart.IsPresent }

& {
    param($options)
    Set-StrictMode -Version Latest
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    $repo = 'Bluscream/openrgb-esphome-plugin-rs'
    $dllName = 'openrgb_esphome_plugin.dll'
    # Release asset per platform; only these builds are published.
    $assets = @{ 'windows-x64' = 'openrgb_esphome_plugin-windows-x64.zip' }
    $base = "https://github.com/$repo/releases/latest/download"

    # Platform.
    $onWindows = ($PSVersionTable.PSEdition -eq 'Desktop') -or $IsWindows
    if ($onWindows) { $os = 'windows' } elseif ($IsMacOS) { $os = 'macos' } else { $os = 'linux' }
    $arch = switch ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()) {
        'X64' { 'x64' }
        'Arm64' { 'arm64' }
        default { $_.ToLowerInvariant() }
    }
    $platform = "$os-$arch"
    if (-not $assets.ContainsKey($platform)) {
        $have = ($assets.Keys | Sort-Object) -join ', '
        throw "No $platform build of $repo is published yet (available: $have). Build it from source: https://github.com/$repo#build"
    }
    $asset = $assets[$platform]

    # OpenRGB's configuration folder (ResourceManager::SetupConfigurationDirectory):
    # %APPDATA%\OpenRGB on Windows, else $XDG_CONFIG_HOME/OpenRGB or ~/.config/OpenRGB.
    if ($options.PluginsDir) {
        $dir = $options.PluginsDir
    }
    elseif ($onWindows) {
        $dir = Join-Path $env:APPDATA 'OpenRGB\plugins'
    }
    elseif ($env:XDG_CONFIG_HOME) {
        $dir = Join-Path $env:XDG_CONFIG_HOME 'OpenRGB/plugins'
    }
    else {
        $dir = Join-Path $HOME '.config/OpenRGB/plugins'
    }

    # Restart policy: yes, no, or ask (interactive sessions only).
    $policy = 'ask'
    if ($options.Yes -or $env:OPENRGB_RESTART -eq 'yes') { $policy = 'yes' }
    if ($options.NoRestart -or $env:OPENRGB_RESTART -eq 'no') { $policy = 'no' }
    $interactive = [Environment]::UserInteractive -and -not [Console]::IsInputRedirected -and
        -not $env:CI -and $Host.Name -ne 'Default Host'
    if ($policy -eq 'ask' -and -not $interactive) { $policy = 'no' }

    if ($PSVersionTable.PSEdition -eq 'Desktop') {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    }

    $work = Join-Path ([IO.Path]::GetTempPath()) ('openrgb-plugin-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Path $work | Out-Null
    try {
        $download = Join-Path $work $asset
        Write-Output "Downloading $base/$asset"
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$asset" -OutFile $download

        # Verify against the release's SHA256SUMS when it has one.
        $sums = Join-Path $work 'SHA256SUMS'
        $haveSums = $true
        try {
            Invoke-WebRequest -UseBasicParsing -Uri "$base/SHA256SUMS" -OutFile $sums
        }
        catch {
            $haveSums = $false
            Write-Warning 'The release has no SHA256SUMS file; the download is not verified.'
        }
        if ($haveSums) {
            $line = Get-Content $sums |
                Where-Object { (($_ -split '\s+', 2)[-1] -replace '^\*', '') -eq $asset } |
                Select-Object -First 1
            if (-not $line) { throw "SHA256SUMS has no entry for $asset" }
            $expected = ($line -split '\s+')[0].ToLowerInvariant()
            $actual = (Get-FileHash -Algorithm SHA256 -LiteralPath $download).Hash.ToLowerInvariant()
            if ($actual -ne $expected) { throw "Checksum mismatch for ${asset}: expected $expected, got $actual" }
            Write-Output "SHA-256 verified ($actual)"
        }

        if ($asset.EndsWith('.zip')) {
            $unpacked = Join-Path $work 'unpacked'
            Expand-Archive -LiteralPath $download -DestinationPath $unpacked
            $found = Get-ChildItem -LiteralPath $unpacked -Recurse -Filter $dllName | Select-Object -First 1
            if (-not $found) { throw "$asset does not contain $dllName" }
            $source = $found.FullName
        }
        else {
            $source = $download
        }

        # A running OpenRGB keeps the plugin loaded (and on Windows locked).
        $restart = $null
        # OPENRGB_PROCESS_NAME: another process name, for testing the restart path.
        $processName = if ($env:OPENRGB_PROCESS_NAME) { $env:OPENRGB_PROCESS_NAME } else { 'OpenRGB' }
        $running = @(Get-Process -Name $processName -ErrorAction SilentlyContinue)
        if ($running.Count -gt 0) {
            $proc = $running[0]
            $mine = $false
            $exe = $null
            $arguments = ''
            if ($onWindows) {
                $cim = Get-CimInstance Win32_Process -Filter "ProcessId = $($proc.Id)"
                $owner = Invoke-CimMethod -InputObject $cim -MethodName GetOwner
                $mine = $owner.ReturnValue -eq 0 -and $owner.User -eq $env:USERNAME -and
                    $proc.SessionId -eq [Diagnostics.Process]::GetCurrentProcess().SessionId
                $exe = $cim.ExecutablePath
                $cmd = [string]$cim.CommandLine
                if ($cmd.StartsWith('"')) {
                    $end = $cmd.IndexOf('"', 1)
                    $arguments = $cmd.Substring($end + 1).Trim()
                }
                else {
                    $space = $cmd.IndexOf(' ')
                    if ($space -ge 0) { $arguments = $cmd.Substring($space + 1).Trim() }
                }
            }
            if (-not $mine -or -not $exe) {
                Write-Warning 'OpenRGB is running as a service, as another user or on another platform; restart it yourself to load the new version.'
            }
            else {
                if ($policy -eq 'ask') {
                    $answer = Read-Host 'OpenRGB is running; restart it now? [y/N]'
                    if ($answer -match '^(y|yes)$') { $policy = 'yes' } else { $policy = 'no' }
                }
                if ($policy -eq 'yes') { $restart = @{ Exe = $exe; Arguments = $arguments; Process = $proc } }
            }
        }

        if ($restart) {
            Write-Output 'Closing OpenRGB...'
            [void]$restart.Process.CloseMainWindow()
            if (-not $restart.Process.WaitForExit(10000)) {
                Write-Warning 'OpenRGB did not close within 10 s; stopping it.'
                Stop-Process -Id $restart.Process.Id -Force
                [void]$restart.Process.WaitForExit(5000)
            }
        }

        New-Item -ItemType Directory -Force -Path $dir | Out-Null
        $target = Join-Path $dir $dllName
        try {
            Copy-Item -LiteralPath $source -Destination $target -Force
        }
        catch {
            if ($running.Count -gt 0 -and -not $restart) {
                throw "Could not replace $target while OpenRGB is running (it holds the file). Close OpenRGB and run this again."
            }
            throw
        }
        Write-Output "Installed $dllName into $dir"

        if ($restart) {
            $start = @{ FilePath = $restart.Exe; WorkingDirectory = (Split-Path -Parent $restart.Exe) }
            if ($restart.Arguments) { $start.ArgumentList = $restart.Arguments }
            Start-Process @start
            Write-Output ("Started $($restart.Exe) $($restart.Arguments)".TrimEnd())
        }
        elseif ($running.Count -gt 0) {
            Write-Warning 'OpenRGB is running: restart it to load the new version.'
        }
    }
    finally {
        Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    }
} $options
