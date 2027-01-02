# Install the Ember agent on Windows.
#
#   irm https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.ps1 | iex
#
# Settings (all optional):
#   $env:EMBER_INSTALL_DIR   where to put ember.exe (default: %LOCALAPPDATA%\Ember\bin)
#   $env:EMBER_DOWNLOAD_BASE where release files live (default: the latest GitHub release)
#   $env:EMBER_NO_SETUP      set to 1 to only install, and run `ember setup` later
$ErrorActionPreference = 'Stop'
# Windows PowerShell 5.1's own progress bar makes downloads much slower, so it
# stays off and curl.exe (part of Windows) draws one instead.
$ProgressPreference = 'SilentlyContinue'

$base = if ($env:EMBER_DOWNLOAD_BASE) { $env:EMBER_DOWNLOAD_BASE } else { 'https://github.com/ims-asb/ember/releases/latest/download' }
$dir = if ($env:EMBER_INSTALL_DIR) { $env:EMBER_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Ember\bin' }
$name = 'ember-windows-x86_64.exe'

# https only. Plain http is allowed for this machine alone, so tests can serve
# files locally.
if (-not ($base.StartsWith('https://') -or $base -match '^http://(127\.0\.0\.1|localhost)(:\d+)?(/|$)')) {
    Write-Error 'EMBER_DOWNLOAD_BASE must start with https://'
}
# Windows PowerShell 5 may default to old TLS versions.
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

if (-not [Environment]::Is64BitOperatingSystem) {
    Write-Error 'Ember needs 64-bit Windows.'
}

New-Item -ItemType Directory -Force -Path $dir | Out-Null
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("ember-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    Write-Host "Downloading $name..."
    $exe = Join-Path $tmp 'ember.exe'
    $done = $false
    $curl = Join-Path $env:SystemRoot 'System32\curl.exe'
    # Only with a console to draw on: redirected, Windows PowerShell would take
    # the bar for errors.
    if ((Test-Path $curl) -and -not [Console]::IsErrorRedirected) {
        $proto = if ($base.StartsWith('https://')) { '=https' } else { '=http,https' }
        try {
            & $curl --proto $proto --tlsv1.2 -fL --progress-bar -o $exe "$base/$name"
            $done = $LASTEXITCODE -eq 0
        } catch {}
    }
    # No curl.exe, or it failed (it ignores the system's proxy settings).
    if (-not $done) { Invoke-WebRequest -UseBasicParsing -Uri "$base/$name" -OutFile $exe }

    # The download must match the release's published checksum. A missing
    # SHA256SUMS file or a missing line for this build stops the install, the
    # same way in Windows PowerShell 5 and PowerShell 7.
    $sums = Join-Path $tmp 'SHA256SUMS'
    try {
        Invoke-WebRequest -UseBasicParsing -Uri "$base/SHA256SUMS" -OutFile $sums
    } catch {
        Write-Error "Could not download SHA256SUMS; not installing."
    }
    # sha256sum on Windows marks binary files with `*` before the name.
    $line = Get-Content $sums | Where-Object { $_ -match "^[0-9a-fA-F]{64} [ *]$([regex]::Escape($name))$" } | Select-Object -First 1
    if (-not $line) { Write-Error "SHA256SUMS has no line for $name; not installing." }
    $want = ($line -split ' ')[0].ToLower()
    $got = (Get-FileHash -Algorithm SHA256 $exe).Hash.ToLower()
    if ($want -ne $got) { Write-Error "Checksum mismatch for $name; not installing." }

    # Windows doesn't let anyone write over a program that is running, and Ember
    # may be, in the background. It can be moved aside, as `ember update` does.
    $target = Join-Path $dir 'ember.exe'
    $aside = $null
    if (Test-Path $target) {
        foreach ($n in @('') + 2..9) {
            $aside = "$target.old$n"
            Remove-Item -Force $aside -ErrorAction SilentlyContinue
            if (-not (Test-Path $aside)) { break }
        }
        Move-Item $target $aside
    }
    try {
        Move-Item $exe $target
    } catch {
        # Nothing works with half a program: put the old one back.
        Remove-Item -Force $target -ErrorAction SilentlyContinue
        if ($aside) { Move-Item $aside $target }
        throw
    }
    # Still in use: Ember deletes it the next time it starts.
    if ($aside) { Remove-Item -Force $aside -ErrorAction SilentlyContinue }
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
Write-Host "Installed $(Join-Path $dir 'ember.exe')"

# Add the folder to the user's PATH (no admin rights needed).
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (-not $userPath) { $userPath = '' }
if (-not ($userPath -split ';' | Where-Object { $_ -eq $dir })) {
    $newPath = if ($userPath) { $userPath.TrimEnd(';') + ";$dir" } else { $dir }
    [Environment]::SetEnvironmentVariable('Path', $newPath, 'User')
    Write-Host "Added $dir to your PATH."
}
# This window too: run through `iex`, the next command here already finds it.
if (-not ($env:Path -split ';' | Where-Object { $_ -eq $dir })) { $env:Path = "$($env:Path.TrimEnd(';'));$dir" }

# Releases up to v0.1.4 have no one-step `ember setup`, so ask the program.
$exe = Join-Path $dir 'ember.exe'
$ErrorActionPreference = 'Continue'
try { & $exe setup --check 2>$null | Out-Null; $guided = $LASTEXITCODE -eq 0 } catch { $guided = $false }

Write-Host ''
if ($guided -and -not $env:EMBER_NO_SETUP) {
    # Set up the tools and editors found, and offer to sign in. It asks before
    # each step, and changes nothing where there is nobody to answer.
    $env:EMBER_INSTALLER = '1'
    & $exe setup
    Remove-Item Env:EMBER_INSTALLER
    if ($LASTEXITCODE -ne 0) { Write-Host "Setup didn't finish. To try again: ember setup" }
    Write-Host ''
} else {
    if ($guided) {
        Write-Host 'Next step: set up your AI tools and editors, and sign in if you like:'
        Write-Host '  ember setup'
    } else {
        Write-Host 'Next step: connect your AI tools (Codex needs no setup):'
        Write-Host '  ember setup all --write'
        Write-Host '(leave off --write to see what it would change first)'
        Write-Host 'To sign in (optional):       ember login --browser'
    }
    Write-Host 'Then check that tracking works:'
    Write-Host '  ember doctor'
    Write-Host ''
    Write-Host 'Later, inside each project:  ember setup git --write'
    Write-Host ''
}
Write-Host 'Ember updates itself about once a day. To stop that: ember update --auto off'
# The install worked. Don't hand a script that runs this the exit code of the
# `setup` calls above, which older releases and a half-done setup make nonzero.
$global:LASTEXITCODE = 0
