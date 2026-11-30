param(
    [string]$Out = (Join-Path $PSScriptRoot '..\assets\app.ico')
)

# Generates assets/app.ico (multi-size, PNG-compressed frames) with System.Drawing and the
# Segoe Fluent Icons font that ships with Windows 11. The icon is committed, so this only
# needs to be re-run when the artwork changes.
Add-Type -AssemblyName System.Drawing

function New-RoundedPath([float]$x, [float]$y, [float]$w, [float]$h, [float]$r) {
    $p = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $r * 2
    $p.AddArc($x, $y, $d, $d, 180, 90)
    $p.AddArc($x + $w - $d, $y, $d, $d, 270, 90)
    $p.AddArc($x + $w - $d, $y + $h - $d, $d, $d, 0, 90)
    $p.AddArc($x, $y + $h - $d, $d, $d, 90, 90)
    $p.CloseFigure()
    return $p
}

function New-IconFrame([int]$size) {
    $bmp = New-Object System.Drawing.Bitmap $size, $size, ([System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.SmoothingMode = 'AntiAlias'
    $g.TextRenderingHint = 'AntiAliasGridFit'
    $g.Clear([System.Drawing.Color]::Transparent)

    $pad = [math]::Max(0.5, $size * 0.03)
    $rect = New-Object System.Drawing.RectangleF $pad, $pad, ($size - 2 * $pad), ($size - 2 * $pad)
    $path = New-RoundedPath $rect.X $rect.Y $rect.Width $rect.Height ($size * 0.22)
    $grad = New-Object System.Drawing.Drawing2D.LinearGradientBrush $rect, ([System.Drawing.Color]::FromArgb(255, 0, 120, 212)), ([System.Drawing.Color]::FromArgb(255, 0, 164, 160)), 45.0
    $g.FillPath($grad, $path)

    $white = [System.Drawing.Brushes]::White
    $fmt = New-Object System.Drawing.StringFormat
    $fmt.Alignment = 'Center'
    $fmt.LineAlignment = 'Center'

    if ($size -ge 32) {
        # speaker (output) big, microphone (input) as an amber badge
        $fontPx = $size * 0.56
        $font = New-Object System.Drawing.Font 'Segoe Fluent Icons', $fontPx, ([System.Drawing.FontStyle]::Regular), ([System.Drawing.GraphicsUnit]::Pixel)
        $spk = New-Object System.Drawing.RectangleF ($size * 0.04), ($size * 0.02), ($size * 0.72), ($size * 0.72)
        $g.DrawString([string][char]0xE767, $font, $white, $spk, $fmt)

        $bd = $size * 0.42
        $bx = $size - $bd - $size * 0.06
        $by = $size - $bd - $size * 0.06
        $amber = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 255, 185, 0))
        $g.FillEllipse($amber, $bx, $by, $bd, $bd)
        $mfont = New-Object System.Drawing.Font 'Segoe Fluent Icons', ($bd * 0.64), ([System.Drawing.FontStyle]::Regular), ([System.Drawing.GraphicsUnit]::Pixel)
        $mrect = New-Object System.Drawing.RectangleF $bx, ($by + $bd * 0.02), $bd, $bd
        $g.DrawString([string][char]0xE720, $mfont, ([System.Drawing.Brushes]::Black), $mrect, $fmt)
    }
    else {
        $font = New-Object System.Drawing.Font 'Segoe Fluent Icons', ($size * 0.78), ([System.Drawing.FontStyle]::Regular), ([System.Drawing.GraphicsUnit]::Pixel)
        $r = New-Object System.Drawing.RectangleF 0, ($size * 0.02), $size, $size
        $g.DrawString([string][char]0xE767, $font, $white, $r, $fmt)
    }

    $g.Dispose()
    return $bmp
}

$sizes = 16, 20, 24, 32, 40, 48, 64, 128, 256
$frames = @()
foreach ($s in $sizes) {
    $bmp = New-IconFrame $s
    $ms = New-Object System.IO.MemoryStream
    $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
    $frames += , @{ Size = $s; Data = $ms.ToArray() }
    $bmp.Dispose()
}

$dir = Split-Path -Parent $Out
if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
$fs = [System.IO.File]::Create($Out)
$bw = New-Object System.IO.BinaryWriter $fs
$bw.Write([uint16]0)
$bw.Write([uint16]1)
$bw.Write([uint16]$frames.Count)
$offset = 6 + 16 * $frames.Count
foreach ($f in $frames) {
    $dim = if ($f.Size -ge 256) { 0 } else { $f.Size }
    $bw.Write([byte]$dim)
    $bw.Write([byte]$dim)
    $bw.Write([byte]0)
    $bw.Write([byte]0)
    $bw.Write([uint16]1)
    $bw.Write([uint16]32)
    $bw.Write([uint32]$f.Data.Length)
    $bw.Write([uint32]$offset)
    $offset += $f.Data.Length
}
foreach ($f in $frames) { $bw.Write($f.Data) }
$bw.Flush()
$fs.Dispose()
Write-Host "Wrote $Out ($($frames.Count) frames)"
