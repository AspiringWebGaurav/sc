Add-Type -AssemblyName System.Drawing

$installerDir = "C:\GITHUB\sc\installer"
if (-not (Test-Path $installerDir)) { New-Item -ItemType Directory -Path $installerDir -Force | Out-Null }

function Draw-ScLogo {
    param([System.Drawing.Graphics]$g, [int]$size)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $pad = [Math]::Max(1.0, $size * 0.04)
    $w = $size - 2.0 * $pad
    $rad = [Math]::Max(2.0, $size * 0.18)

    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $rad * 2.0
    $path.AddArc($pad, $pad, $d, $d, 180, 90)
    $path.AddArc($pad + $w - $d, $pad, $d, $d, 270, 90)
    $path.AddArc($pad + $w - $d, $pad + $w - $d, $d, $d, 0, 90)
    $path.AddArc($pad, $pad + $w - $d, $d, $d, 90, 90)
    $path.CloseFigure()

    $bgBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 255, 255, 255))
    $g.FillPath($bgBrush, $path)

    $rimWidth = [Math]::Max(1.0, $size * 0.045)
    $rimPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 212, 212, 216), $rimWidth)
    $g.DrawPath($rimPen, $path)

    # Slate #0F172A L-corner brackets
    $stroke = [Math]::Max(1.5, $size * 0.095)
    $slatePen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 15, 23, 42), $stroke)
    $slatePen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $slatePen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
    $slatePen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round

    $m = $size * 0.23
    $arm = $size * 0.17
    $r = $size - $m

    # Top-left
    $g.DrawLines($slatePen, [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new($m, $m + $arm),
        [System.Drawing.PointF]::new($m, $m),
        [System.Drawing.PointF]::new($m + $arm, $m)
    ))
    # Top-right
    $g.DrawLines($slatePen, [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new($r - $arm, $m),
        [System.Drawing.PointF]::new($r, $m),
        [System.Drawing.PointF]::new($r, $m + $arm)
    ))
    # Bottom-left
    $g.DrawLines($slatePen, [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new($m, $r - $arm),
        [System.Drawing.PointF]::new($m, $r),
        [System.Drawing.PointF]::new($m + $arm, $r)
    ))
    # Bottom-right
    $g.DrawLines($slatePen, [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new($r - $arm, $r),
        [System.Drawing.PointF]::new($r, $r),
        [System.Drawing.PointF]::new($r, $r - $arm)
    ))

    # Emerald #10B981 center dot
    $dotR = [Math]::Max(1.6, $size * 0.105)
    $cx = $size / 2.0
    $emeraldBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 16, 185, 129))
    $g.FillEllipse($emeraldBrush, [float]($cx - $dotR), [float]($cx - $dotR), [float]($dotR * 2.0), [float]($dotR * 2.0))

    $bgBrush.Dispose(); $rimPen.Dispose(); $slatePen.Dispose(); $emeraldBrush.Dispose(); $path.Dispose()
}

function Draw-TrashIcon {
    param([System.Drawing.Graphics]$g, [int]$size)
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.PixelOffsetMode = [System.Drawing.Drawing2D.PixelOffsetMode]::HighQuality
    $g.Clear([System.Drawing.Color]::Transparent)

    $pad = [Math]::Max(1.0, $size * 0.04)
    $w = $size - 2.0 * $pad
    $rad = [Math]::Max(2.0, $size * 0.18)

    $path = New-Object System.Drawing.Drawing2D.GraphicsPath
    $d = $rad * 2.0
    $path.AddArc($pad, $pad, $d, $d, 180, 90)
    $path.AddArc($pad + $w - $d, $pad, $d, $d, 270, 90)
    $path.AddArc($pad + $w - $d, $pad + $w - $d, $d, $d, 0, 90)
    $path.AddArc($pad, $pad + $w - $d, $d, $d, 90, 90)
    $path.CloseFigure()

    $bgBrush = New-Object System.Drawing.SolidBrush([System.Drawing.Color]::FromArgb(255, 255, 255, 255))
    $g.FillPath($bgBrush, $path)

    $rimWidth = [Math]::Max(1.0, $size * 0.045)
    $rimPen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 212, 212, 216), $rimWidth)
    $g.DrawPath($rimPen, $path)

    $stroke = [Math]::Max(1.4, $size * 0.08)
    $pen = New-Object System.Drawing.Pen([System.Drawing.Color]::FromArgb(255, 225, 29, 72), $stroke)
    $pen.StartCap = [System.Drawing.Drawing2D.LineCap]::Round
    $pen.EndCap = [System.Drawing.Drawing2D.LineCap]::Round
    $pen.LineJoin = [System.Drawing.Drawing2D.LineJoin]::Round

    # Lid bar
    $yLid = $size * 0.30
    $g.DrawLine($pen, [float]($size * 0.24), [float]$yLid, [float]($size * 0.76), [float]$yLid)
    # Handle
    $g.DrawLine($pen, [float]($size * 0.40), [float]($size * 0.22), [float]($size * 0.60), [float]($size * 0.22))
    $g.DrawLine($pen, [float]($size * 0.40), [float]($size * 0.22), [float]($size * 0.40), [float]$yLid)
    $g.DrawLine($pen, [float]($size * 0.60), [float]($size * 0.22), [float]($size * 0.60), [float]$yLid)
    # Bin body
    $g.DrawLines($pen, [System.Drawing.PointF[]]@(
        [System.Drawing.PointF]::new($size * 0.30, $yLid),
        [System.Drawing.PointF]::new($size * 0.34, $size * 0.76),
        [System.Drawing.PointF]::new($size * 0.66, $size * 0.76),
        [System.Drawing.PointF]::new($size * 0.70, $yLid)
    ))
    # Inner vertical slats
    $g.DrawLine($pen, [float]($size * 0.44), [float]($size * 0.42), [float]($size * 0.45), [float]($size * 0.65))
    $g.DrawLine($pen, [float]($size * 0.56), [float]($size * 0.42), [float]($size * 0.55), [float]($size * 0.65))

    $bgBrush.Dispose(); $rimPen.Dispose(); $pen.Dispose(); $path.Dispose()
}

function Save-MultiSizeIco {
    param([scriptblock]$drawFn, [string]$outPath)
    $sizes = @(16, 32, 48, 256)
    $frames = @()
    foreach ($s in $sizes) {
        $bmp = New-Object System.Drawing.Bitmap($s, $s, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $g = [System.Drawing.Graphics]::FromImage($bmp)
        & $drawFn $g $s
        $g.Dispose()
        $ms = New-Object System.IO.MemoryStream
        $bmp.Save($ms, [System.Drawing.Imaging.ImageFormat]::Png)
        $bmp.Dispose()
        $frames += @{ Size = $s; Bytes = $ms.ToArray() }
        $ms.Dispose()
    }

    $fs = [System.IO.File]::Create($outPath)
    $bw = New-Object System.IO.BinaryWriter($fs)
    # ICONDIR
    $bw.Write([uint16]0)
    $bw.Write([uint16]1)
    $bw.Write([uint16]$frames.Count)

    $offset = 6 + (16 * $frames.Count)
    foreach ($f in $frames) {
        $dim = if ($f.Size -eq 256) { [byte]0 } else { [byte]$f.Size }
        $bw.Write($dim)
        $bw.Write($dim)
        $bw.Write([byte]0)
        $bw.Write([byte]0)
        $bw.Write([uint16]1)
        $bw.Write([uint16]32)
        $bw.Write([uint32]$f.Bytes.Length)
        $bw.Write([uint32]$offset)
        $offset += $f.Bytes.Length
    }
    foreach ($f in $frames) {
        $bw.Write($f.Bytes)
    }
    $bw.Close()
    $fs.Close()
}

Save-MultiSizeIco -drawFn ${function:Draw-ScLogo} -outPath "$installerDir\icon.ico"
Save-MultiSizeIco -drawFn ${function:Draw-TrashIcon} -outPath "$installerDir\uninstall.ico"

# Generate 150x57 24-bit BMP header for NSIS
$hdr = New-Object System.Drawing.Bitmap(150, 57, [System.Drawing.Imaging.PixelFormat]::Format24bppRgb)
$gh = [System.Drawing.Graphics]::FromImage($hdr)
$gh.Clear([System.Drawing.Color]::White)
$logoBmp = New-Object System.Drawing.Bitmap(40, 40, [System.Drawing.Imaging.PixelFormat]::Format32bppArgb)
$gl = [System.Drawing.Graphics]::FromImage($logoBmp)
Draw-ScLogo $gl 40
$gl.Dispose()
$gh.DrawImage($logoBmp, 102, 8, 40, 40)
$logoBmp.Dispose()
$gh.Dispose()
$hdr.Save("$installerDir\nsis-header.bmp", [System.Drawing.Imaging.ImageFormat]::Bmp)
$hdr.Dispose()

Write-Output "Generated icon.ico, uninstall.ico, nsis-header.bmp"
