# Install the Ember agent on Windows.
#
#   irm https://raw.githubusercontent.com/ims-asb/ember/main/scripts/install.ps1 | iex
#
# Settings (all optional):
#   $env:EMBER_INSTALL_DIR   where to put ember.exe (default: %LOCALAPPDATA%\Ember\bin)
#   $env:EMBER_DOWNLOAD_BASE where release files live (default: the latest GitHub release)
$ErrorActionPreference = 'Stop'

$base = if ($env:EMBER_DOWNLOAD_BASE) { $env:EMBER_DOWNLOAD_BASE } else { 'https://github.com/ims-asb/ember/releases/latest/download' }
$dir = if ($env:EMBER_INSTALL_DIR) { $env:EMBER_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Ember\bin' }
$name = 'ember-windows-x86_64.exe'

if (-not [Environment]::Is64BitOperatingSystem) {
    Write-Error 'Ember needs 64-bit Windows.'
}

New-Item -ItemType Directory -Force -Path $dir | Out-Null
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("ember-" + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    Write-Host "Downloading $name..."
    $exe = Join-Path $tmp 'ember.exe'
    Invoke-WebRequest -UseBasicParsing -Uri "$base/$name" -OutFile $exe

    # Check the download against the published checksums when we can.
    try {
        $sums = Join-Path $tmp 'SHA256SUMS'
        Invoke-WebRequest -UseBasicParsing -Uri "$base/SHA256SUMS" -OutFile $sums
        $line = Get-Content $sums | Where-Object { $_ -match " $([regex]::Escape($name))$" } | Select-Object -First 1
        if ($line) {
            $want = ($line -split ' ')[0].ToLower()
            $got = (Get-FileHash -Algorithm SHA256 $exe).Hash.ToLower()
            if ($want -ne $got) { Write-Error "Checksum mismatch for $name; not installing." }
        }
    } catch [System.Net.WebException] { }

    Move-Item -Force $exe (Join-Path $dir 'ember.exe')
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
Write-Host "Installed $(Join-Path $dir 'ember.exe')"

# Add the folder to the user's PATH (no admin rights needed).
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (-not ($userPath -split ';' | Where-Object { $_ -eq $dir })) {
    [Environment]::SetEnvironmentVariable('Path', ($userPath.TrimEnd(';') + ";$dir"), 'User')
    Write-Host "Added $dir to your PATH. Open a new terminal to use ``ember``."
}

Write-Host ''
Write-Host 'Next, connect your AI tools (each shows the change first; add --write to apply):'
Write-Host '  ember setup claude-code'
Write-Host '  ember setup cursor'
Write-Host '  ember setup git        (run inside each project)'
