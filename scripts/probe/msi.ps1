. "$PSScriptRoot\common.ps1"
function Inst { Get-ItemProperty HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*,HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*,HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\* -ErrorAction SilentlyContinue | Where-Object { $_.DisplayName -like '*mber*' } | ForEach-Object { Write-Host "  installed: $($_.DisplayName) $($_.DisplayVersion) $($_.PSPath)" } }
$app = "$env:ProgramFiles\Ember\ember-app.exe"
New-Item -ItemType Directory -Force "$env:USERPROFILE\.claude" | Out-Null
foreach ($v in 'v0.1.1','v0.1.3','v0.1.4') {
  $m = "$pwd\$v.msi"
  Invoke-WebRequest -UseBasicParsing "https://github.com/ims-asb/ember/releases/download/$v/ember-app-windows-x86_64.msi" -OutFile $m
  $p = Start-Process msiexec -ArgumentList '/i', "`"$m`"", '/qn', '/norestart', '/l*v', "$v.log" -Wait -PassThru
  Write-Host "$v install exit $($p.ExitCode)"
  Inst
  Get-ChildItem "$env:ProgramFiles\Ember" | Out-Host
  $p = Start-Process $app -ArgumentList 'setup claude-code --write' -Wait -PassThru; Write-Host "setup $($p.ExitCode)"
  foreach ($a in 'activity','hand-edits','hand-coding') { $p = Start-Process $app -ArgumentList "auto on $a" -Wait -PassThru; Write-Host "auto on $a $($p.ExitCode)" }
  $p = Start-Process $app -ArgumentList 'apps start' -Wait -PassThru; Write-Host "apps start $($p.ExitCode)"
  Start-Process $app; Start-Sleep 8
  Show-Ember
}
$p = Start-Process msiexec -ArgumentList '/x', "`"$pwd\v0.1.4.msi`"", '/qn', '/norestart', '/l*v', "x.log" -Wait -PassThru
Write-Host "uninstall exit $($p.ExitCode)"
Start-Sleep 5; Inst; Show-Ember
Get-ChildItem "$env:ProgramFiles\Ember" -ErrorAction SilentlyContinue | Out-Host
reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run | Out-Host
Get-Content "$env:USERPROFILE\.claude\settings.json" | Out-Host
Select-String -Path v0.1.4.log -Pattern 'in use|RestartManager|Return value 3|reboot' | Select-Object -First 20 | Out-Host
