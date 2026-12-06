<#
.SYNOPSIS
    Regenerates docs/banner.png: the README banner with the plugin icon, name and tagline.

.DESCRIPTION
    Draws a 1280x320 PNG with rounded corners (transparent outside): a dark background with a
    subtle gradient tinted from the two most common hues of docs/icon.png, the icon on the left,
    the name large and a one-line tagline below it, in a system font (Segoe UI, or the default
    sans-serif where it is missing). Uses only System.Drawing, so the output is reproducible
    on the same machine. The icon keeps its own licence (see the README section
    "Logos and trademarks").

.EXAMPLE
    pwsh tools/banner/make-banner.ps1
#>
[CmdletBinding()]
param(
    [string] $Title = 'ESPHome Rust Plugin',
    [string] $Tagline = 'ESPHome RGB lights as OpenRGB devices, directly over the native API',
    [string] $Kicker = 'OpenRGB plugin  ·  Rust',
    [string] $Icon = (Join-Path $PSScriptRoot '..\..\docs\icon.png'),
    [string] $Out = (Join-Path $PSScriptRoot '..\..\docs\banner.png'),
    [int] $Width = 1280,
    [int] $Height = 320
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

function Get-IconHue([System.Drawing.Bitmap] $Bitmap) {
    # Saturation-weighted hue histogram (36 bins); returns the two strongest bin centres.
    $bins = New-Object double[] 36
    $step = [Math]::Max(1, [int]($Bitmap.Width / 128))
    for ($y = 0; $y -lt $Bitmap.Height; $y += $step) {
        for ($x = 0; $x -lt $Bitmap.Width; $x += $step) {
            $c = $Bitmap.GetPixel($x, $y)
            if ($c.A -lt 128) { continue }
            $s = $c.GetSaturation(); $l = $c.GetBrightness()
            if ($s -lt 0.3 -or $l -lt 0.15 -or $l -gt 0.9) { continue }
            $bins[[int]($c.GetHue() / 10) % 36] += $s
        }
    }
    $order = 0..35 | Sort-Object { -$bins[$_] }
    $first = $order[0]
    # Second hue: the strongest bin at least 40 degrees away from the first.
    $second = $order | Where-Object { [Math]::Min([Math]::Abs($_ - $first), 36 - [Math]::Abs($_ - $first)) -ge 4 } |
        Select-Object -First 1
    if ($null -eq $second -or $bins[$second] -eq 0) { $second = $first }
    return @(($first * 10 + 5), ($second * 10 + 5))
}

function ConvertFrom-Hsl([double] $H, [double] $S, [double] $L, [int] $A = 255) {
    $c = (1 - [Math]::Abs(2 * $L - 1)) * $S
    $hp = $H / 60.0
    $x = $c * (1 - [Math]::Abs($hp % 2 - 1))
    $r, $g, $b = switch ([int][Math]::Floor($hp) % 6) {
        0 { $c, $x, 0 } 1 { $x, $c, 0 } 2 { 0, $c, $x }
        3 { 0, $x, $c } 4 { $x, 0, $c } default { $c, 0, $x }
    }
    $m = $L - $c / 2
    return [System.Drawing.Color]::FromArgb($A, [int](255 * ($r + $m)), [int](255 * ($g + $m)), [int](255 * ($b + $m)))
}

function New-RoundedPath([single] $X, [single] $Y, [single] $W, [single] $H, [single] $R) {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = 2 * $R
    $p.AddArc($X, $Y, $d, $d, 180, 90)
    $p.AddArc($X + $W - $d, $Y, $d, $d, 270, 90)
    $p.AddArc($X + $W - $d, $Y + $H - $d, $d, $d, 0, 90)
    $p.AddArc($X, $Y + $H - $d, $d, $d, 90, 90)
    $p.CloseFigure()
    return $p
}

function Get-FontFamily {
    $installed = (New-Object System.Drawing.Text.InstalledFontCollection).Families.Name
    foreach ($name in 'Segoe UI', 'Segoe UI Variable Display', 'Noto Sans', 'DejaVu Sans', 'Arial') {
        if ($installed -contains $name) { return $name }
    }
    return [System.Drawing.FontFamily]::GenericSansSerif.Name
}

function Get-FittingFont([System.Drawing.Graphics] $G, [string] $Text, [string] $Family,
    [System.Drawing.FontStyle] $Style, [single] $Size, [single] $MaxWidth) {
    while ($true) {
        $font = New-Object System.Drawing.Font($Family, $Size, $Style, [System.Drawing.GraphicsUnit]::Pixel)
        if ($G.MeasureString($Text, $font).Width -le $MaxWidth -or $Size -le 12) { return $font }
        $font.Dispose(); $Size -= 2
    }
}

$iconImg = New-Object System.Drawing.Bitmap((Resolve-Path $Icon).Path)
$hueA, $hueB = Get-IconHue $iconImg
$canvas = New-Object System.Drawing.Bitmap($Width, $Height, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$g = [System.Drawing.Graphics]::FromImage($canvas)
try {
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    $g.Clear([System.Drawing.Color]::Transparent)

    $shape = New-RoundedPath 0 0 ($Width - 1) ($Height - 1) 28
    $g.SetClip($shape)

    # Background: dark diagonal gradient between the two icon hues.
    $rect = New-Object System.Drawing.Rectangle(0, 0, $Width, $Height)
    $bg = New-Object System.Drawing.Drawing2D.LinearGradientBrush($rect,
        (ConvertFrom-Hsl $hueA 0.45 0.13), (ConvertFrom-Hsl $hueB 0.35 0.07), [single]20)
    $g.FillRectangle($bg, $rect); $bg.Dispose()

    # Soft glow behind the icon.
    $glowSize = [int]($Height * 1.5)
    $glowPath = New-Object System.Drawing.Drawing2D.GraphicsPath
    $glowPath.AddEllipse([int](40 + $Height * 0.4 - $glowSize / 2), [int](($Height - $glowSize) / 2), $glowSize, $glowSize)
    $glow = New-Object System.Drawing.Drawing2D.PathGradientBrush($glowPath)
    $glow.CenterColor = ConvertFrom-Hsl $hueA 0.7 0.5 70
    $glow.SurroundColors = @([System.Drawing.Color]::FromArgb(0, 0, 0, 0))
    $g.FillPath($glow, $glowPath); $glow.Dispose(); $glowPath.Dispose()

    # Icon, keeping its aspect ratio.
    $iconBox = [int]($Height * 0.78)
    $scale = [Math]::Min($iconBox / $iconImg.Width, $iconBox / $iconImg.Height)
    $iw = [int]($iconImg.Width * $scale); $ih = [int]($iconImg.Height * $scale)
    $ix = 48 + [int](($iconBox - $iw) / 2); $iy = [int](($Height - $ih) / 2)
    $g.DrawImage($iconImg, $ix, $iy, $iw, $ih)

    # Text block, vertically centred.
    $family = Get-FontFamily
    $textX = [single](48 + $iconBox + 44)
    $maxW = [single]($Width - $textX - 48)
    $kickFont = New-Object System.Drawing.Font($family, 20, [System.Drawing.FontStyle]::Bold, [System.Drawing.GraphicsUnit]::Pixel)
    $titleFont = Get-FittingFont $g $Title $family ([System.Drawing.FontStyle]::Bold) 64 $maxW
    $tagFont = Get-FittingFont $g $Tagline $family ([System.Drawing.FontStyle]::Regular) 28 $maxW
    $kickH = $g.MeasureString($Kicker, $kickFont).Height
    $titleH = $g.MeasureString($Title, $titleFont).Height
    $tagH = $g.MeasureString($Tagline, $tagFont).Height
    $y = [single](($Height - ($kickH + $titleH + 10 + $tagH)) / 2)
    $kickBrush = New-Object System.Drawing.SolidBrush((ConvertFrom-Hsl $hueA 0.85 0.72))
    $g.DrawString($Kicker.ToUpperInvariant(), $kickFont, $kickBrush, $textX, $y); $y += $kickH
    $g.DrawString($Title, $titleFont, [System.Drawing.Brushes]::White, $textX - 3, $y); $y += $titleH + 10
    $tagBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(215, 222, 226, 232))
    $g.DrawString($Tagline, $tagFont, $tagBrush, $textX, $y)
    $kickBrush.Dispose(); $tagBrush.Dispose(); $kickFont.Dispose(); $titleFont.Dispose(); $tagFont.Dispose()

    # Thin border in the icon hue.
    $g.ResetClip()
    $pen = New-Object System.Drawing.Pen((ConvertFrom-Hsl $hueA 0.6 0.5 90), 2)
    $g.DrawPath($pen, $shape); $pen.Dispose(); $shape.Dispose()
}
finally {
    $g.Dispose()
    $iconImg.Dispose()
}
$outPath = [IO.Path]::GetFullPath($Out)
New-Item -ItemType Directory -Force (Split-Path $outPath) | Out-Null
$canvas.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)
$canvas.Dispose()
Write-Output "wrote $outPath ($Width x $Height)"
