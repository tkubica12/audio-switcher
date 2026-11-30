<#
.SYNOPSIS
    Regenerates the screenshots in docs/ from the demo data built into the app.

.DESCRIPTION
    `audio-switcher --shots <dir>` draws the flyout and the settings window offscreen with
    made-up devices, so the images carry no personal data. This script runs it and converts
    the bitmaps to PNG.

.EXAMPLE
    cargo build --release
    pwsh tools/make-screenshots.ps1
#>
[CmdletBinding()]
param(
    [string]$Exe = (Join-Path $PSScriptRoot '..\target\release\audio-switcher.exe'),
    [string]$Out = (Join-Path $PSScriptRoot '..\docs')
)

$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing

$Exe = (Resolve-Path $Exe).Path
$work = Join-Path ([IO.Path]::GetTempPath()) ("audio-switcher-shots-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $work | Out-Null
New-Item -ItemType Directory -Path $Out -Force | Out-Null
$Out = (Resolve-Path $Out).Path

try {
    # The exe is a GUI-subsystem program, so wait for it explicitly.
    $p = Start-Process -FilePath $Exe -ArgumentList @('--shots', "`"$work`"") -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw "audio-switcher --shots failed with exit code $($p.ExitCode)" }

    foreach ($bmp in Get-ChildItem $work -Filter '*.bmp') {
        $png = Join-Path $Out ([IO.Path]::ChangeExtension($bmp.Name, '.png'))
        $img = [System.Drawing.Image]::FromFile($bmp.FullName)
        try { $img.Save($png, [System.Drawing.Imaging.ImageFormat]::Png) } finally { $img.Dispose() }
        Write-Host "wrote $png"
    }
}
finally {
    Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
}
