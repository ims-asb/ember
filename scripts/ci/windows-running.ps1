# Installing again and uninstalling must work while Ember runs in the background.
# Windows can't write over or delete a program that is running.
#
#   scripts/ci/windows-running.ps1   ($env:EMBER_DOWNLOAD_BASE serves the release files)
$ErrorActionPreference = 'Stop'
$scripts = Split-Path $PSScriptRoot
$script:failed = $false
function Check($what, $ok) {
    if ($ok) { Write-Host "ok   $what" } else { Write-Host "FAIL $what"; $script:failed = $true }
}
function Works($what, $script) {
    try { & "$scripts\$script" | Out-Null; Check $what $true } catch { Write-Host "     $_"; Check $what $false }
}

$top = Join-Path $env:TEMP 'ember running test'
$env:EMBER_NO_SETUP = '1'
$env:EMBER_INSTALL_DIR = Join-Path $top 'bin'
$env:EMBER_DIR = Join-Path $top 'data'
$env:EMBER_NO_UPDATE_CHECK = '1'
$exe = Join-Path $env:EMBER_INSTALL_DIR 'ember.exe'
function Running { @(Get-Process ember* | Where-Object { $_.Path -and $_.Path.StartsWith($env:EMBER_INSTALL_DIR) }) }
# A hook waits for its input, so it runs for as long as nothing is written to it.
function Start-Ember {
    $info = New-Object Diagnostics.ProcessStartInfo $exe, 'hook claude-code'
    $info.UseShellExecute = $false
    $info.RedirectStandardInput = $true
    [Diagnostics.Process]::Start($info)
}

& "$scripts\install.ps1" | Out-Null
$first = Start-Ember
Start-Sleep 1
Check 'the first one runs' (-not $first.HasExited)
Works 'install again while it runs' 'install.ps1'
Check 'the new one is there' ((& $exe --version) -like 'ember *')
$second = Start-Ember
Start-Sleep 1
Check 'the second one runs' (-not $second.HasExited)
Works 'and once more while both run' 'install.ps1'
Check 'the new one is there' ((& $exe --version) -like 'ember *')
$third = Start-Ember
Works 'uninstall while all of them run' 'uninstall.ps1'
Check 'nothing still runs' (-not (Running))
Check 'and the folder is gone' (-not (Test-Path $env:EMBER_INSTALL_DIR))

foreach ($p in $first, $second, $third) { if (-not $p.HasExited) { $p.Kill() } }
if ($script:failed) { exit 1 }
