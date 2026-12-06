# Remove the Stoke agent from Windows.
#
#   irm https://raw.githubusercontent.com/ims-asb/stoke/main/scripts/uninstall.ps1 | iex
#
# Settings (all optional):
#   $env:STOKE_INSTALL_DIR   where stoke.exe was installed (default: %LOCALAPPDATA%\Stoke\bin)
#   $env:STOKE_PURGE = '1'   also delete your local log in %USERPROFILE%\.stoke
$ErrorActionPreference = 'Stop'

$dir = if ($env:STOKE_INSTALL_DIR) { $env:STOKE_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Stoke\bin' }
$exe = Join-Path $dir 'stoke.exe'
# Take Stoke's hooks out of your AI tools first (it needs stoke.exe, so it comes
# before deleting it). Your own hooks are kept, and each file is backed up.
if (Test-Path $exe) {
    try { & $exe setup all --remove --write } catch { Write-Host 'Could not remove the hooks automatically; see the list below.' }
}

if (Test-Path $exe) {
    Remove-Item -Force $exe
    Write-Host "Removed $exe"
} else {
    Write-Host "No stoke.exe found in $dir"
}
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
foreach ($f in @(
    (Join-Path $home_ '.config\opencode\plugins\stoke.js'),
    (Join-Path $(if ($env:XDG_CONFIG_HOME) { $env:XDG_CONFIG_HOME } else { Join-Path $home_ '.config' }) 'amp\plugins\stoke.js'),
    (Join-Path $(if ($env:COPILOT_HOME) { $env:COPILOT_HOME } else { Join-Path $home_ '.copilot' }) 'hooks\stoke.json')
)) {
    if (Test-Path $f) { Remove-Item -Force $f; Write-Host "Removed $f" }
}

Write-Host ''
Write-Host 'Stoke''s hooks are still listed in these files, if you set them up. Open each'
Write-Host 'one and delete the entries whose command mentions stoke (a hook whose program'
Write-Host 'is missing is harmless, but your AI tool may print a warning):'
Write-Host '  %USERPROFILE%\.claude\settings.json'
Write-Host '  %USERPROFILE%\.cursor\hooks.json'
Write-Host '  %USERPROFILE%\.gemini\settings.json'
Write-Host '  %USERPROFILE%\.qwen\settings.json'
Write-Host '  %USERPROFILE%\.gemini\config\hooks.json   (Antigravity: delete the "stoke" entry)'
Write-Host 'A copy of each file from before Stoke changed it is next to it, named *.stoke-backup.'

$data = if ($env:STOKE_DIR) { $env:STOKE_DIR } else { Join-Path $home_ '.stoke' }
if ($env:STOKE_PURGE -eq '1') {
    Remove-Item -Recurse -Force $data -ErrorAction SilentlyContinue
    Write-Host 'Deleted your local Stoke log.'
} else {
    Write-Host "Your local log is kept in $data. Set `$env:STOKE_PURGE = '1' and run again to delete it."
}
