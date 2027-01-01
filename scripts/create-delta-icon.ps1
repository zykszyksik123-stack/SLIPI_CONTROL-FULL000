$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Drawing
$root=Split-Path $PSScriptRoot -Parent
$directory=Join-Path $root 'apps\slipi\src-tauri\icons'
[IO.Directory]::CreateDirectory($directory) | Out-Null
$images=@()
foreach($size in @(16,24,32,48,64,128,256)){
    $large=New-Object Drawing.Bitmap ($size*4),($size*4)
    $graphics=[Drawing.Graphics]::FromImage($large)
    try{
        $graphics.SmoothingMode='AntiAlias'
        $graphics.Clear([Drawing.Color]::Transparent)
        $graphics.ScaleTransform(($size*4/64),($size*4/64))
        $outer=New-Object Drawing.Drawing2D.GraphicsPath
        $outer.AddLines([Drawing.PointF[]]@((New-Object Drawing.PointF 27,13),(New-Object Drawing.PointF 7,52),(New-Object Drawing.PointF 57,52),(New-Object Drawing.PointF 35,9)))
        $inner=New-Object Drawing.Drawing2D.GraphicsPath
        $inner.AddLines([Drawing.PointF[]]@((New-Object Drawing.PointF 30,27),(New-Object Drawing.PointF 22,42),(New-Object Drawing.PointF 39,42)))
        $brush=New-Object Drawing.Drawing2D.LinearGradientBrush (New-Object Drawing.Point 10,8),(New-Object Drawing.Point 54,55),([Drawing.ColorTranslator]::FromHtml('#DFB9FF')),([Drawing.ColorTranslator]::FromHtml('#9854F5'))
        $pen=New-Object Drawing.Pen $brush,4.4
        $pen.StartCap='Round';$pen.EndCap='Round';$pen.LineJoin='Round'
        $graphics.DrawPath($pen,$outer);$pen.Width=4;$graphics.DrawPath($pen,$inner)
        $pen.Dispose();$brush.Dispose();$outer.Dispose();$inner.Dispose()
    }finally{$graphics.Dispose()}
    $bitmap=New-Object Drawing.Bitmap $size,$size
    $graphics=[Drawing.Graphics]::FromImage($bitmap)
    try{$graphics.InterpolationMode='HighQualityBicubic';$graphics.DrawImage($large,0,0,$size,$size)}finally{$graphics.Dispose();$large.Dispose()}
    $stream=New-Object IO.MemoryStream
    try{
        $bitmap.Save($stream,[Drawing.Imaging.ImageFormat]::Png)
        $images+=,@{Size=$size;Bytes=$stream.ToArray()}
        if($size -eq 256){$bitmap.Save((Join-Path $directory 'icon.png'),[Drawing.Imaging.ImageFormat]::Png)}
    }finally{$stream.Dispose();$bitmap.Dispose()}
}
$file=[IO.File]::Create((Join-Path $directory 'icon.ico'))
$writer=New-Object IO.BinaryWriter $file
try{
    $writer.Write([uint16]0);$writer.Write([uint16]1);$writer.Write([uint16]$images.Count)
    $offset=6+16*$images.Count
    foreach($image in $images){
        $dimension=if($image.Size -eq 256){0}else{$image.Size}
        $writer.Write([byte]$dimension);$writer.Write([byte]$dimension);$writer.Write([byte]0);$writer.Write([byte]0)
        $writer.Write([uint16]1);$writer.Write([uint16]32);$writer.Write([uint32]$image.Bytes.Length);$writer.Write([uint32]$offset)
        $offset+=$image.Bytes.Length
    }
    foreach($image in $images){$writer.Write([byte[]]$image.Bytes)}
}finally{$writer.Dispose();$file.Dispose()}
Write-Output 'Delta 2.0 icon generated (16–256 px).'
