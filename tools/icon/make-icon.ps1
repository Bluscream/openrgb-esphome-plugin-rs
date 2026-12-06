<#
.SYNOPSIS
    Regenerates docs/icon.png: the project logo with a Rust logo badge in one corner
    (top-right, rotated 15 degrees clockwise, by default).

.DESCRIPTION
    logo.png is the project's official logo, used unmodified apart from trimming transparent
    margins and scaling. The badge is rust-badge.png, the official Rust logo recoloured to Rust
    orange by make-badge.ps1. Output is a 525x525 32-bit PNG with a transparent background,
    the size the official OpenRGB Effects plugin uses for its plugin-list icon. Also writes
    preview.png: the icon on OpenRGB's dark background and on white.

    Sources: see the README section "Logos and trademarks".

.EXAMPLE
    pwsh tools/icon/make-icon.ps1
#>
[CmdletBinding()]
param(
    [string] $Logo = (Join-Path $PSScriptRoot 'logo.png'),
    [string] $Badge = (Join-Path $PSScriptRoot 'rust-badge.png'),
    [string] $Preview = (Join-Path $PSScriptRoot 'preview.png'),
    [string] $Out = (Join-Path $PSScriptRoot '..\..\docs\icon.png'),
    [int] $Size = 525,
    [double] $BadgeFraction = 0.42,
    [double] $BadgeMargin = 0.01,
    [ValidateSet('TopRight', 'TopLeft', 'BottomRight', 'BottomLeft')]
    [string] $Corner = 'TopRight',
    # Degrees, clockwise.
    [double] $BadgeAngle = 15
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

function New-HighQualityGraphics([System.Drawing.Image] $Image) {
    $g = [System.Drawing.Graphics]::FromImage($Image)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.InterpolationMode = [System.Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.CompositingQuality = [System.Drawing.Drawing2D.CompositingQuality]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)
    return $g
}

function Get-OpaqueBounds([System.Drawing.Image] $Image) {
    $bmp = New-Object System.Drawing.Bitmap($Image)
    $rect = New-Object System.Drawing.Rectangle(0, 0, $bmp.Width, $bmp.Height)
    $data = $bmp.LockBits($rect, [System.Drawing.Imaging.ImageLockMode]::ReadOnly,
        [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $bytes = New-Object byte[] ($data.Stride * $bmp.Height)
    [System.Runtime.InteropServices.Marshal]::Copy($data.Scan0, $bytes, 0, $bytes.Length)
    $bmp.UnlockBits($data)
    $minX = $bmp.Width; $minY = $bmp.Height; $maxX = -1; $maxY = -1
    for ($y = 0; $y -lt $bmp.Height; $y++) {
        $row = $y * $data.Stride
        for ($x = 0; $x -lt $bmp.Width; $x++) {
            if ($bytes[$row + 4 * $x + 3] -ne 0) {
                if ($x -lt $minX) { $minX = $x }
                if ($x -gt $maxX) { $maxX = $x }
                if ($y -lt $minY) { $minY = $y }
                if ($y -gt $maxY) { $maxY = $y }
            }
        }
    }
    $bmp.Dispose()
    if ($maxX -lt 0) { throw 'logo is fully transparent' }
    return New-Object System.Drawing.Rectangle($minX, $minY, ($maxX - $minX + 1), ($maxY - $minY + 1))
}

$canvas = New-Object System.Drawing.Bitmap($Size, $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$g = New-HighQualityGraphics $canvas
$logoImg = [System.Drawing.Image]::FromFile((Resolve-Path $Logo))
$badgeImg = [System.Drawing.Image]::FromFile((Resolve-Path $Badge))
try {
    # Logo: trim fully transparent margins, fit inside the canvas, keep aspect ratio, centred.
    $src = Get-OpaqueBounds $logoImg
    $scale = [Math]::Min($Size / $src.Width, $Size / $src.Height)
    $w = [int][Math]::Round($src.Width * $scale)
    $h = [int][Math]::Round($src.Height * $scale)
    $dst = New-Object System.Drawing.Rectangle([int](($Size - $w) / 2), [int](($Size - $h) / 2), $w, $h)
    $g.DrawImage($logoImg, $dst, $src, [System.Drawing.GraphicsUnit]::Pixel)

    # Badge: the orange Rust logo (see make-badge.ps1), no backdrop, same size, offset and
    # angle in every icon, fully inside the canvas.
    $b = Get-OpaqueBounds $badgeImg
    $d = [int][Math]::Round($Size * $BadgeFraction)
    $margin = [int][Math]::Round($Size * $BadgeMargin)
    $near = $margin + $d / 2.0
    $far = $Size - $margin - $d / 2.0
    $cx = if ($Corner -like '*Right') { $far } else { $near }
    $cy = if ($Corner -like 'Bottom*') { $far } else { $near }
    # Rotate about the badge centre; the logo is round, so it stays inside its d x d box.
    $g.TranslateTransform([single]$cx, [single]$cy)
    $g.RotateTransform([single]$BadgeAngle)
    $badgeDst = New-Object System.Drawing.RectangleF((-$d / 2.0), (-$d / 2.0), $d, $d)
    $g.DrawImage($badgeImg, $badgeDst, [System.Drawing.RectangleF]$b, [System.Drawing.GraphicsUnit]::Pixel)
    $g.ResetTransform()
}
finally {
    $g.Dispose()
    $logoImg.Dispose()
    $badgeImg.Dispose()
}
$outPath = [IO.Path]::GetFullPath($Out)
New-Item -ItemType Directory -Force (Split-Path $outPath) | Out-Null
$canvas.Save($outPath, [System.Drawing.Imaging.ImageFormat]::Png)

# Preview: the icon at full size on OpenRGB's dark background and on white.
$sheet = New-Object System.Drawing.Bitmap((2 * $Size), $Size, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$p = [System.Drawing.Graphics]::FromImage($sheet)
$p.Clear([System.Drawing.Color]::FromArgb(43, 43, 43))
$p.FillRectangle([System.Drawing.Brushes]::White, $Size, 0, $Size, $Size)
$p.DrawImage($canvas, 0, 0, $Size, $Size)
$p.DrawImage($canvas, $Size, 0, $Size, $Size)
$p.Dispose()
$sheet.Save([IO.Path]::GetFullPath($Preview), [System.Drawing.Imaging.ImageFormat]::Png)
$sheet.Dispose()
$canvas.Dispose()
Write-Output "wrote $outPath ($Size x $Size)"
