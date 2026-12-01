<#
.SYNOPSIS
    Installs, updates or removes audio-switcher for the current user.

.DESCRIPTION
    Downloads audio-switcher.exe from a GitHub Release of tkubica12/audio-switcher, checks its
    SHA-256 checksum, stops a running copy, installs the file into
    %LOCALAPPDATA%\Programs\audio-switcher, adds a Start menu shortcut, turns on "Start with
    Windows" (new installations only) and starts the app. Run it again to update.

    No administrator rights are needed. The settings in %APPDATA%\audio-switcher are never
    changed or removed.

.PARAMETER Version
    The release to install, for example 0.1.0 or v0.1.0. The default, latest, is the newest
    release.

.PARAMETER InstallDir
    The folder to install into. Default: %LOCALAPPDATA%\Programs\audio-switcher

.PARAMETER NoAutostart
    Do not turn on "Start with Windows" for a new installation. A setting that already exists is
    kept as it is.

.PARAMETER NoLaunch
    Do not start the app when the installation is done.

.PARAMETER Uninstall
    Remove the program, the Start menu shortcut and the "Start with Windows" entry. The settings
    are kept.

.PARAMETER BaseUrl
    For testing: download audio-switcher.exe and audio-switcher.exe.sha256 from this folder URL
    instead of from GitHub.

.EXAMPLE
    irm https://raw.githubusercontent.com/tkubica12/audio-switcher/main/install.ps1 | iex

.EXAMPLE
    & ([scriptblock]::Create((irm https://raw.githubusercontent.com/tkubica12/audio-switcher/main/install.ps1))) -Version 0.1.0 -NoAutostart

.EXAMPLE
    .\install.ps1 -Uninstall

.LINK
    https://github.com/tkubica12/audio-switcher
#>
[CmdletBinding()]
param(
    [string]$Version = 'latest',
    [string]$InstallDir = '',
    [switch]$NoAutostart,
    [switch]$NoLaunch,
    [switch]$Uninstall,
    [string]$BaseUrl = ''
)

# Everything runs in a child scope so that nothing leaks into the caller's session when this
# script is piped to Invoke-Expression. The script never calls exit for the same reason.
& {
    param(
        [string]$Version,
        [string]$InstallDir,
        [bool]$NoAutostart,
        [bool]$NoLaunch,
        [bool]$Uninstall,
        [string]$BaseUrl
    )

    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'

    $Repo = 'tkubica12/audio-switcher'
    $AppName = 'audio-switcher'
    $ExeName = 'audio-switcher.exe'
    $RunKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
    $ApprovedKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run'

    # Copies of the app running in this Windows session, optionally only the one started from $OnlyPath.
    function Get-RunningApp([string]$OnlyPath) {
        $session = [Diagnostics.Process]::GetCurrentProcess().SessionId
        @(Get-Process -Name $AppName -ErrorAction SilentlyContinue |
            Where-Object { $_.SessionId -eq $session -and (-not $OnlyPath -or (Test-SamePath $_.Path $OnlyPath)) })
    }

    # Asks the running copy to exit with "--quit" (this removes its tray icon cleanly) and
    # ends the process only when that does not work.
    function Stop-RunningApp([string]$Quitter, [string]$OnlyPath) {
        if (@(Get-RunningApp $OnlyPath).Count -eq 0) { return }
        Write-Host 'Stopping the running audio-switcher ...'
        if ($Quitter -and (Test-Path -LiteralPath $Quitter)) {
            Start-Process -FilePath $Quitter -ArgumentList '--quit' -WindowStyle Hidden -Wait | Out-Null
        }
        $deadline = [DateTime]::UtcNow.AddSeconds(10)
        while (@(Get-RunningApp $OnlyPath).Count -gt 0 -and [DateTime]::UtcNow -lt $deadline) {
            Start-Sleep -Milliseconds 200
        }
        foreach ($p in (Get-RunningApp $OnlyPath)) {
            Write-Host "  It did not exit, ending process $($p.Id)."
            Stop-Process -Id $p.Id -Force
            [void]$p.WaitForExit(5000)
        }
    }

    # The file may stay locked for a moment after the process ended (antivirus, Explorer).
    function Invoke-WithRetry([scriptblock]$Action, [string]$Failure) {
        $last = $null
        for ($i = 0; $i -lt 25; $i++) {
            try {
                & $Action
                return
            }
            catch {
                $last = $_
                Start-Sleep -Milliseconds 200
            }
        }
        throw "$Failure $($last.Exception.Message)"
    }

    function Save-Url([string]$Url, [string]$Path) {
        try {
            Invoke-WebRequest -Uri $Url -OutFile $Path -UseBasicParsing
        }
        catch {
            throw "Could not download $Url ($($_.Exception.Message)). The releases are listed at https://github.com/$Repo/releases"
        }
    }

    function Test-SamePath([string]$A, [string]$B) {
        if (-not $A -or -not $B) { return $false }
        [string]::Equals($A.Trim().Trim('"'), $B.Trim().Trim('"'), [StringComparison]::OrdinalIgnoreCase)
    }

    function Get-AutostartCommand {
        $item = Get-ItemProperty -Path $RunKey -Name $AppName -ErrorAction SilentlyContinue
        if ($item) { return [string]$item.$AppName }
        return $null
    }

    # The same two values the app writes itself when "Start with Windows" is ticked.
    function Set-AutostartEntry([string]$Exe, [bool]$MarkEnabled) {
        if (-not (Test-Path $RunKey)) { New-Item -Path $RunKey -Force | Out-Null }
        New-ItemProperty -Path $RunKey -Name $AppName -Value ('"' + $Exe + '"') -PropertyType String -Force | Out-Null
        if ($MarkEnabled) {
            if (-not (Test-Path $ApprovedKey)) { New-Item -Path $ApprovedKey -Force | Out-Null }
            $enabled = [byte[]](2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0)
            New-ItemProperty -Path $ApprovedKey -Name $AppName -Value $enabled -PropertyType Binary -Force | Out-Null
        }
    }

    function Remove-AutostartEntry {
        Remove-ItemProperty -Path $RunKey -Name $AppName -ErrorAction SilentlyContinue
        Remove-ItemProperty -Path $ApprovedKey -Name $AppName -ErrorAction SilentlyContinue
    }

    function Get-ShortcutTarget([string]$Path) {
        $shell = New-Object -ComObject WScript.Shell
        try { return [string]$shell.CreateShortcut($Path).TargetPath }
        finally { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell) }
    }

    function Save-Shortcut([string]$Path, [string]$Exe, [string]$Dir) {
        $shell = New-Object -ComObject WScript.Shell
        try {
            $link = $shell.CreateShortcut($Path)
            $link.TargetPath = $Exe
            $link.WorkingDirectory = $Dir
            $link.IconLocation = "$Exe,0"
            $link.Description = 'Switch the default audio output and input'
            $link.Save()
        }
        finally { [void][Runtime.InteropServices.Marshal]::ReleaseComObject($shell) }
    }

    $work = $null
    try {
        [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
        if (-not [Environment]::Is64BitOperatingSystem) {
            throw 'audio-switcher is built for 64-bit Windows.'
        }

        if (-not $InstallDir) { $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\audio-switcher' }
        $InstallDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($InstallDir)
        $target = Join-Path $InstallDir $ExeName
        $shortcutPath = Join-Path ([Environment]::GetFolderPath('Programs')) "$AppName.lnk"
        $configFile = Join-Path (Join-Path $env:APPDATA $AppName) 'config.toml'

        if ($Uninstall) {
            Write-Host "Removing audio-switcher from $InstallDir ..."
            Stop-RunningApp $target $target
            if (Test-Path -LiteralPath $target) {
                Invoke-WithRetry { Remove-Item -LiteralPath $target -Force } "Cannot delete $target."
                Write-Host "  Removed $target"
            }
            if ((Test-Path -LiteralPath $InstallDir) -and -not (Get-ChildItem -LiteralPath $InstallDir -Force)) {
                Remove-Item -LiteralPath $InstallDir -Force
            }
            if ((Test-Path -LiteralPath $shortcutPath) -and (Test-SamePath (Get-ShortcutTarget $shortcutPath) $target)) {
                Remove-Item -LiteralPath $shortcutPath -Force
                Write-Host '  Removed the Start menu shortcut'
            }
            if (Test-SamePath (Get-AutostartCommand) $target) {
                Remove-AutostartEntry
                Write-Host '  Removed "Start with Windows"'
            }
            Write-Host 'Done.'
            if (Test-Path -LiteralPath (Split-Path $configFile)) {
                Write-Host "Your settings were kept in $(Split-Path $configFile). Delete that folder to remove them too."
            }
            return
        }

        $tag = ''
        if ($Version -and $Version.Trim() -ne 'latest') {
            $number = $Version.Trim() -replace '^[vV]', ''
            if ($number -notmatch '^\d+\.\d+\.\d+([-+.][0-9A-Za-z.-]+)?$') {
                throw "'$Version' is not a version number. Use latest or something like 0.1.0."
            }
            $tag = "v$number"
        }
        if ($BaseUrl) { $base = $BaseUrl.TrimEnd('/') }
        elseif ($tag) { $base = "https://github.com/$Repo/releases/download/$tag" }
        else { $base = "https://github.com/$Repo/releases/latest/download" }

        $work = Join-Path ([IO.Path]::GetTempPath()) ('audio-switcher-install-' + [Guid]::NewGuid().ToString('N'))
        New-Item -ItemType Directory -Path $work | Out-Null
        $download = Join-Path $work $ExeName
        $checksumFile = "$download.sha256"

        if ($tag) { $what = $tag } else { $what = 'the latest release' }
        Write-Host "Downloading audio-switcher ($what) ..."
        Save-Url "$base/$ExeName" $download
        Save-Url "$base/$ExeName.sha256" $checksumFile

        $checksumText = [string](Get-Content -LiteralPath $checksumFile -Raw)
        $expected = ($checksumText.Trim() -split '\s+')[0].ToLowerInvariant()
        if ($expected -notmatch '^[0-9a-f]{64}$') {
            throw "The checksum file is not valid: '$checksumText'"
        }
        $actual = (Get-FileHash -LiteralPath $download -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($actual -ne $expected) {
            throw "The download is damaged (SHA-256 $actual, expected $expected). Nothing was installed."
        }
        Write-Host "  SHA-256 verified: $actual"

        $newVersion = [Diagnostics.FileVersionInfo]::GetVersionInfo($download).ProductVersion
        if ($tag -and $newVersion -ne $tag.Substring(1)) {
            throw "The download is version $newVersion, not $($tag.Substring(1)). Nothing was installed."
        }
        $oldVersion = $null
        if (Test-Path -LiteralPath $target) {
            $oldVersion = [Diagnostics.FileVersionInfo]::GetVersionInfo($target).ProductVersion
        }
        $oldAutostart = Get-AutostartCommand
        if (-not $oldVersion) { Write-Host "Installing audio-switcher $newVersion" }
        elseif ($oldVersion -eq $newVersion) { Write-Host "Reinstalling audio-switcher $newVersion" }
        else { Write-Host "Updating audio-switcher $oldVersion -> $newVersion" }

        Stop-RunningApp $download

        New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
        Invoke-WithRetry { Copy-Item -LiteralPath $download -Destination $target -Force } "Cannot replace $target."
        Unblock-File -LiteralPath $target
        $installed = (Get-FileHash -LiteralPath $target -Algorithm SHA256).Hash.ToLowerInvariant()
        if ($installed -ne $expected) {
            throw "$target does not match the download. Antivirus software may have changed it."
        }
        Write-Host "  Installed $target"

        try {
            Save-Shortcut $shortcutPath $target $InstallDir
            Write-Host '  Start menu shortcut: audio-switcher'
        }
        catch {
            Write-Warning "Could not create the Start menu shortcut: $($_.Exception.Message)"
        }

        # A new installation turns "Start with Windows" on. An update keeps the user's choice
        # and only points an existing entry at the installed file.
        $fresh = (-not $oldVersion) -and (-not $oldAutostart)
        if ($oldAutostart) { Set-AutostartEntry $target $false; $autostart = 'on' }
        elseif ($fresh -and -not $NoAutostart) { Set-AutostartEntry $target $true; $autostart = 'on' }
        else { $autostart = 'off' }

        Write-Host ''
        Write-Host "audio-switcher $newVersion is installed."
        Write-Host "  Program:            $target"
        Write-Host "  Settings:           $configFile"
        Write-Host "  Start with Windows: $autostart (switch it in the tray menu or in Settings)"

        if (-not $NoLaunch) {
            Start-Process -FilePath $target -WorkingDirectory $InstallDir
            Start-Sleep -Milliseconds 1500
            if (@(Get-RunningApp).Count -gt 0) {
                Write-Host ''
                Write-Host 'audio-switcher is running. Click the tray icon next to the clock (top half = input, bottom half = output) to switch devices.'
                Write-Host 'No icon? Open the hidden-icons arrow and drag it out, or start "audio-switcher" from the Start menu.'
            }
            else {
                Write-Warning 'audio-switcher did not start. Run it from the Start menu, or with --log to write %LOCALAPPDATA%\audio-switcher\log.txt.'
            }
        }
    }
    finally {
        if ($work -and (Test-Path -LiteralPath $work)) {
            Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
        }
    }
} $Version $InstallDir $NoAutostart.IsPresent $NoLaunch.IsPresent $Uninstall.IsPresent $BaseUrl
