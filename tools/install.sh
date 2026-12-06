#!/bin/sh
# Installs ESPHome Rust Plugin into OpenRGB's plugins folder from the latest GitHub release.
#
#   curl -fsSL https://raw.githubusercontent.com/Bluscream/openrgb-esphome-plugin-rs/main/tools/install.sh | sh
#   sh tools/install.sh [--plugins-dir DIR] [--yes | --no-restart]
#   curl -fsSL .../install.sh | sh -s -- --yes
#
# POSIX sh; Linux, macOS, and Git Bash / MSYS2 / Cygwin on Windows. No root needed.
#   --plugins-dir DIR / OPENRGB_PLUGINS_DIR   install somewhere else than OpenRGB's own folder
#   --yes             / OPENRGB_RESTART=yes   restart a running OpenRGB without asking
#   --no-restart      / OPENRGB_RESTART=no    never restart, never ask
# Without either, the terminal (/dev/tty) is asked (default No); without a terminal it only warns.
set -eu

REPO='Bluscream/openrgb-esphome-plugin-rs'
DLL='openrgb_esphome_plugin.dll'
BASE="https://github.com/$REPO/releases/latest/download"

# Release asset per platform; only these builds are published.
asset_for() {
    case "$1" in
        windows-x64) echo 'openrgb_esphome_plugin-windows-x64.zip' ;;
        *) echo '' ;;
    esac
}
AVAILABLE='windows-x64'

die() {
    echo "error: $*" >&2
    exit 1
}
warn() { echo "warning: $*" >&2; }

plugins_dir="${OPENRGB_PLUGINS_DIR:-}"
policy=ask
case "${OPENRGB_RESTART:-}" in
    yes) policy=yes ;;
    no) policy=no ;;
esac
while [ $# -gt 0 ]; do
    case "$1" in
        --plugins-dir) [ $# -ge 2 ] || die '--plugins-dir needs a value'; plugins_dir=$2; shift 2 ;;
        --yes | -y) policy=yes; shift ;;
        --no-restart) policy=no; shift ;;
        *) die "unknown option: $1" ;;
    esac
done

# Platform.
case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=macos ;;
    MINGW* | MSYS* | CYGWIN*) os=windows ;;
    *) os=$(uname -s | tr '[:upper:]' '[:lower:]') ;;
esac
case "$(uname -m)" in
    x86_64 | amd64) arch=x64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) arch=$(uname -m) ;;
esac
asset=$(asset_for "$os-$arch")
[ -n "$asset" ] || die "no $os-$arch build of $REPO is published yet (available: $AVAILABLE). Build it from source: https://github.com/$REPO#build"

# OpenRGB's configuration folder (ResourceManager::SetupConfigurationDirectory):
# %APPDATA%\OpenRGB on Windows, else $XDG_CONFIG_HOME/OpenRGB or ~/.config/OpenRGB.
if [ -z "$plugins_dir" ]; then
    if [ "$os" = windows ]; then
        [ -n "${APPDATA:-}" ] || die 'APPDATA is not set'
        appdata=$APPDATA
        if command -v cygpath >/dev/null 2>&1; then appdata=$(cygpath -u "$APPDATA"); fi
        plugins_dir="$appdata/OpenRGB/plugins"
    elif [ -n "${XDG_CONFIG_HOME:-}" ]; then
        plugins_dir="$XDG_CONFIG_HOME/OpenRGB/plugins"
    else
        plugins_dir="$HOME/.config/OpenRGB/plugins"
    fi
fi

# Interactive only with a usable terminal and outside CI.
if [ "$policy" = ask ]; then
    if [ -n "${CI:-}" ] || ! { : </dev/tty; } 2>/dev/null; then policy=no; fi
fi

fetch() {
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL -o "$2" "$1"
    elif command -v wget >/dev/null 2>&1; then
        wget -q -O "$2" "$1"
    else
        die 'needs curl or wget'
    fi
}

sha256() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d' ' -f1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d' ' -f1
    else
        echo ''
    fi
}

work=$(mktemp -d 2>/dev/null || mktemp -d -t openrgb-plugin)
trap 'rm -rf "$work"' EXIT INT TERM

echo "Downloading $BASE/$asset"
fetch "$BASE/$asset" "$work/$asset"

# Verify against the release's SHA256SUMS when it has one.
if fetch "$BASE/SHA256SUMS" "$work/SHA256SUMS" 2>/dev/null; then
    expected=$(awk -v a="$asset" '{ n = $2; sub(/^\*/, "", n); if (n == a) { print tolower($1); exit } }' "$work/SHA256SUMS")
    [ -n "$expected" ] || die "SHA256SUMS has no entry for $asset"
    actual=$(sha256 "$work/$asset")
    if [ -z "$actual" ]; then
        warn 'no sha256sum or shasum found; the download is not verified'
    elif [ "$actual" != "$expected" ]; then
        die "checksum mismatch for $asset: expected $expected, got $actual"
    else
        echo "SHA-256 verified ($actual)"
    fi
else
    warn 'the release has no SHA256SUMS file; the download is not verified'
fi

case "$asset" in
    *.zip)
        mkdir "$work/unpacked"
        if command -v unzip >/dev/null 2>&1; then
            unzip -q "$work/$asset" -d "$work/unpacked"
        else
            # bsdtar (macOS, Windows 10+ tar.exe) reads zip files.
            tar -xf "$work/$asset" -C "$work/unpacked" || die 'needs unzip or bsdtar to extract the zip'
        fi
        source_file=$(find "$work/unpacked" -name "$DLL" | head -n 1)
        [ -n "$source_file" ] || die "$asset does not contain $DLL"
        ;;
    *) source_file="$work/$asset" ;;
esac

# A running OpenRGB keeps the plugin loaded (and on Windows locked).
# OPENRGB_PROCESS_NAME: another process name, for testing the restart path.
proc_name="${OPENRGB_PROCESS_NAME:-OpenRGB}"
running=''
exe=''
args=''
mine=no
if [ "$os" = windows ]; then
    # PowerShell code: its $ must reach powershell.exe unexpanded.
    # shellcheck disable=SC2016
    info=$(PROC="$proc_name.exe" powershell.exe -NoProfile -NonInteractive -Command '
        $p = Get-CimInstance Win32_Process | Where-Object { $_.Name -eq $env:PROC } | Select-Object -First 1
        if ($p) {
            $o = Invoke-CimMethod -InputObject $p -MethodName GetOwner
            $mine = $o.ReturnValue -eq 0 -and $o.User -eq $env:USERNAME -and
                $p.SessionId -eq [Diagnostics.Process]::GetCurrentProcess().SessionId
            $cmd = [string]$p.CommandLine
            if ($cmd.StartsWith([char]34)) { $a = $cmd.Substring($cmd.IndexOf([char]34, 1) + 1).Trim() }
            elseif ($cmd.Contains(" ")) { $a = $cmd.Substring($cmd.IndexOf(" ") + 1).Trim() }
            else { $a = "" }
            "$($p.ProcessId)`t$mine`t$($p.ExecutablePath)`t$a"
        }' 2>/dev/null | tr -d '\r') || info=''
    if [ -n "$info" ]; then
        running=$(printf '%s' "$info" | cut -f1)
        [ "$(printf '%s' "$info" | cut -f2)" = True ] && mine=yes
        exe=$(printf '%s' "$info" | cut -f3)
        args=$(printf '%s' "$info" | cut -f4-)
    fi
else
    running=$(pgrep -x -u "$(id -u)" -i "$proc_name" 2>/dev/null | head -n 1 || true)
    if [ -n "$running" ]; then
        mine=yes
        if [ -r "/proc/$running/exe" ]; then
            exe=$(readlink "/proc/$running/exe")
            # Arguments after argv[0], NUL-separated.
            args=$(tr '\0' '\n' <"/proc/$running/cmdline" | tail -n +2 | tr '\n' ' ')
        else
            exe=$(ps -p "$running" -o comm= 2>/dev/null || true)
            args=$(ps -p "$running" -o args= 2>/dev/null | cut -d' ' -f2- || true)
            [ "$args" = "$(ps -p "$running" -o args= 2>/dev/null || true)" ] && args=''
        fi
    elif pgrep -x -i "$proc_name" >/dev/null 2>&1; then
        running=other
    fi
fi

restart=no
if [ -n "$running" ]; then
    if [ "$mine" != yes ] || [ -z "$exe" ]; then
        warn 'OpenRGB is running as a service or as another user; restart it yourself to load the new version'
    else
        if [ "$policy" = ask ]; then
            printf 'OpenRGB is running; restart it now? [y/N] ' >/dev/tty
            read -r answer </dev/tty || answer=''
            case "$answer" in y | Y | yes | YES) policy=yes ;; *) policy=no ;; esac
        fi
        [ "$policy" = yes ] && restart=yes
    fi
fi

if [ "$restart" = yes ]; then
    echo 'Closing OpenRGB...'
    if [ "$os" = windows ]; then
        powershell.exe -NoProfile -NonInteractive -Command "
            \$p = Get-Process -Id $running -ErrorAction SilentlyContinue
            if (\$p) {
                [void]\$p.CloseMainWindow()
                if (-not \$p.WaitForExit(10000)) { Stop-Process -Id $running -Force; [void]\$p.WaitForExit(5000) }
            }" || die 'could not stop OpenRGB'
    else
        kill -TERM "$running" 2>/dev/null || true
        i=0
        while kill -0 "$running" 2>/dev/null && [ $i -lt 20 ]; do
            sleep 0.5
            i=$((i + 1))
        done
        if kill -0 "$running" 2>/dev/null; then
            warn 'OpenRGB did not close within 10 s; killing it'
            kill -KILL "$running" 2>/dev/null || true
            sleep 1
        fi
    fi
fi

mkdir -p "$plugins_dir"
if ! cp -f "$source_file" "$plugins_dir/$DLL"; then
    if [ -n "$running" ] && [ "$restart" = no ]; then
        die "could not replace $plugins_dir/$DLL while OpenRGB is running (it holds the file). Close OpenRGB and run this again"
    fi
    die "could not copy $DLL into $plugins_dir"
fi
echo "Installed $DLL into $plugins_dir"

if [ "$restart" = yes ]; then
    if [ "$os" = windows ]; then
        win_exe=$exe
        # Start-Process detaches; the arguments are passed through as one string. PowerShell
        # code: its $ must reach powershell.exe unexpanded.
        # shellcheck disable=SC2016
        EXE="$win_exe" ARGS="$args" powershell.exe -NoProfile -NonInteractive -Command '
            $s = @{ FilePath = $env:EXE; WorkingDirectory = (Split-Path -Parent $env:EXE) }
            if ($env:ARGS) { $s.ArgumentList = $env:ARGS }
            Start-Process @s' || die 'could not start OpenRGB again'
    else
        # Word splitting of the saved arguments is intended here.
        # shellcheck disable=SC2086
        nohup "$exe" $args >/dev/null 2>&1 &
    fi
    echo "Started $exe $args"
elif [ -n "$running" ]; then
    warn 'OpenRGB is running: restart it to load the new version'
fi
