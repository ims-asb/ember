. "$PSScriptRoot\common.ps1"
# -Wait would also wait for the watcher the app starts.
function Run($exe, $argline) { $p = Start-Process $exe -ArgumentList $argline -PassThru; $null = $p.Handle; if (-not $p.WaitForExit(120000)) { Write-Host 'TIMEOUT' }; $p }
function Inst { Get-ItemProperty HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*,HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*,HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\* -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -like '*mber*' } | ForEach-Object { Write-Host "  installed: $($_.DisplayName) $($_.DisplayVersion) $($_.PSPath)" } }
$app = "$env:ProgramFiles\Ember\ember-app.exe"
New-Item -ItemType Directory -Force "$env:USERPROFILE\.claude" | Out-Null
foreach ($v in 'v0.1.1','v0.1.3','v0.1.4') {
  $m = "$pwd\$v.msi"
  Invoke-WebRequest -UseBasicParsing "https://github.com/ims-asb/ember/releases/download/$v/ember-app-windows-x86_64.msi" -OutFile $m
  $p = Run msiexec @('/i', "`"$m`"", '/qn', '/norestart', '/l*v', "$v.log")
  Write-Host "$v install exit $($p.ExitCode)"
  Inst
  Get-ChildItem "$env:ProgramFiles\Ember" | Out-Host
  $p = Run $app 'setup claude-code --write'; Write-Host "setup $($p.ExitCode)"
  foreach ($a in 'activity','hand-edits','hand-coding') { $p = Run $app "auto on $a"; Write-Host "auto on $a $($p.ExitCode)" }
  $p = Run $app 'apps start'; Write-Host "apps start $($p.ExitCode)"
  Start-Process $app; Start-Sleep 8
  Show-Ember
}
$p = Run msiexec @('/x', "`"$pwd\v0.1.4.msi`"", '/qn', '/norestart', '/l*v', "x.log")
Write-Host "uninstall exit $($p.ExitCode)"
Start-Sleep 5; Inst; Show-Ember
Get-ChildItem "$env:ProgramFiles\Ember" -ErrorAction SilentlyContinue | Out-Host
reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run | Out-Host
Get-Content "$env:USERPROFILE\.claude\settings.json" | Out-Host
Select-String -Path v0.1.4.log -Pattern 'in use|RestartManager|Return value 3|reboot' | Select-Object -First 20 | Out-Host

exit 0
