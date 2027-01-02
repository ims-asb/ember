# Remove the Ember agent from Windows.
#
#   irm https://raw.githubusercontent.com/ims-asb/ember/main/scripts/uninstall.ps1 | iex
#
# Settings (all optional):
#   $env:EMBER_INSTALL_DIR   where ember.exe was installed (default: %LOCALAPPDATA%\Ember\bin)
#   $env:EMBER_PURGE = '1'   also delete your local log in %USERPROFILE%\.ember
$ErrorActionPreference = 'Stop'

$dir = if ($env:EMBER_INSTALL_DIR) { $env:EMBER_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Ember\bin' }
$exe = Join-Path $dir 'ember.exe'
# Take Ember's hooks out of your AI tools first (it needs ember.exe, so it comes
# before deleting it). Your own hooks are kept, and each file is backed up.
if (Test-Path $exe) {
    try { & $exe setup all --remove --write } catch { Write-Host 'Could not remove the hooks automatically; see the list below.' }
}

# Windows can't delete a program that is running, and Ember may be, in the
# background or in a terminal. That includes the last version (ember.exe.old).
$running = @(Get-Process ember* | Where-Object { $_.Path -and $_.Path.StartsWith($exe, [StringComparison]::OrdinalIgnoreCase) })
if ($running) {
    $running | Stop-Process -Force -ErrorAction SilentlyContinue
    $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
}
if (Test-Path $exe) {
    Remove-Item -Force $exe
    Write-Host "Removed $exe"
} else {
    Write-Host "No ember.exe found in $dir"
}
foreach ($n in @('') + 2..9) { Remove-Item -Force "$exe.old$n" -ErrorAction SilentlyContinue }
if ((Test-Path $dir) -and -not (Get-ChildItem $dir -Force)) { Remove-Item $dir -Force }

# Take the folder back out of the user's PATH.
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($userPath) {
    $kept = @($userPath -split ';' | Where-Object { $_ -and $_ -ne $dir })
    if ($kept.Count -ne @($userPath -split ';' | Where-Object { $_ }).Count) {
        [Environment]::SetEnvironmentVariable('Path', ($kept -join ';'), 'User')
        Write-Host "Removed $dir from your PATH."
    }
}

$home_ = if ($env:USERPROFILE) { $env:USERPROFILE } else { $HOME }
# Ember's own plugin files can simply be deleted, if the step above couldn't. A
# plugin of yours that has the same name doesn't start with Ember's first line.
foreach ($f in @(
    (Join-Path $home_ '.config\opencode\plugins\ember.js'),
    (Join-Path $home_ '.config\kilo\plugins\ember.js'),
    (Join-Path $(if ($env:XDG_CONFIG_HOME) { $env:XDG_CONFIG_HOME } else { Join-Path $home_ '.config' }) 'amp\plugins\ember.js')
)) {
    if ((Test-Path $f) -and "$(Get-Content $f -TotalCount 1)".StartsWith('// Added by Ember')) {
        Remove-Item -Force $f
        Write-Host "Removed $f"
    }
}

Write-Host ''
Write-Host 'If any hooks are left (the step above takes them out of the tools it finds),'
Write-Host 'open these files and delete the entries whose command mentions ember (a hook'
Write-Host 'whose program is missing is harmless, but your AI tool may print a warning):'
Write-Host '  %USERPROFILE%\.claude\settings.json'
Write-Host '  %USERPROFILE%\.cursor\hooks.json'
Write-Host '  %USERPROFILE%\.copilot\hooks\ember.json   (Copilot, or %COPILOT_HOME%)'
Write-Host '  %USERPROFILE%\.gemini\settings.json'
Write-Host '  %USERPROFILE%\.qwen\settings.json'
Write-Host '  %USERPROFILE%\.gemini\config\hooks.json   (Antigravity: delete the "ember" entry)'
Write-Host '  %USERPROFILE%\.factory\settings.json   (Droid)'
Write-Host '  %USERPROFILE%\.codeium\windsurf\hooks.json   (Windsurf)'
Write-Host '  %USERPROFILE%\.junie\config.json   (Junie, or %JUNIE_HOME%)'
Write-Host 'Next to each file is a copy from just before Ember''s last change to it, named'
Write-Host '*.ember-backup. Taking the hooks out was that change, so the copy still has them.'

$data = if ($env:EMBER_DIR) { $env:EMBER_DIR } else { Join-Path $home_ '.ember' }
if ($env:EMBER_PURGE -eq '1') {
    Remove-Item -Recurse -Force $data -ErrorAction SilentlyContinue
    Write-Host 'Deleted your local Ember log.'
} else {
    Write-Host "Your local log is kept in $data. Set `$env:EMBER_PURGE = '1' and run again to delete it."
}
