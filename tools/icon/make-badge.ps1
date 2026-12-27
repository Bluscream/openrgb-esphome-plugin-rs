<#
.SYNOPSIS
    Regenerates rust-badge.png from the official Rust logo (rust-logo.svg, rust-lang/rust-artwork).

.DESCRIPTION
    The only change to the artwork is its colour: black strokes and fills become Rust orange
    (#CE422B, as on rust-lang.org). The gear's interior, the R's counter and the mount holes
    stay transparent. Rasterised with headless Microsoft Edge on a transparent background.
    make-icon.ps1 then composites the PNG; run this one only when the SVG changes.
#>
[CmdletBinding()]
param(
    [string] $Svg = (Join-Path $PSScriptRoot 'rust-logo.svg'),
    [string] $Out = (Join-Path $PSScriptRoot 'rust-badge.png'),
    [string] $Colour = '#CE422B',
    [int] $Size = 512,
    [string] $Edge = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$text = Get-Content -Raw (Resolve-Path $Svg)
# ImgBot minifies the SVG: black becomes #000 and width comes before height.
$text = $text.Replace('stroke="#000"', 'stroke="black"').Replace('width="106" height="106"', 'height="106" width="106"')
# The ring has fill="none"; keep it and recolour only its stroke.
$text = $text.Replace('fill="none" stroke="black"', "fill=`"none`" stroke=`"$Colour`"")
# Every other stroked shape (R, cogs, mounts) is also filled with the default (black) fill.
$text = $text.Replace('stroke="black"', "stroke=`"$Colour`" fill=`"$Colour`"")
# Size the drawing to the requested raster size; the mask's hole circles keep their default
# black, which is what cuts them out.
$text = $text.Replace('height="106" width="106"', "height=`"$Size`" width=`"$Size`" viewBox=`"0 0 106 106`"")
if ($text -match 'stroke="black"' -or $text -notmatch 'viewBox=' -or $text -notmatch [regex]::Escape("stroke=`"$Colour`"")) { throw 'unexpected rust-logo.svg layout' }

$work = Join-Path ([IO.Path]::GetTempPath()) ("rust-badge-" + [Guid]::NewGuid())
New-Item -ItemType Directory $work | Out-Null
try {
    $svgPath = Join-Path $work 'badge.svg'
    Set-Content -LiteralPath $svgPath -Value $text -Encoding utf8
    $outPath = [IO.Path]::GetFullPath($Out)
    if (Test-Path $outPath) { Remove-Item -LiteralPath $outPath }
    & $Edge --headless=new --disable-gpu --hide-scrollbars --default-background-color=00000000 `
        "--user-data-dir=$work\profile" "--window-size=$Size,$Size" "--screenshot=$outPath" `
        ([Uri]$svgPath).AbsoluteUri 2>&1 | Out-Null
    for ($i = 0; $i -lt 50 -and -not (Test-Path $outPath); $i++) { Start-Sleep -Milliseconds 200 }
    if (-not (Test-Path $outPath)) { throw 'Edge did not write the screenshot' }
    Write-Output "wrote $outPath"
}
finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
}
