$ErrorActionPreference = 'Stop'
$app = "$env:ProgramFiles\Ember\ember-app.exe"
$claude = "$env:USERPROFILE\.claude\settings.json"
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
New-Item -ItemType Directory -Force (Split-Path $claude) | Out-Null
Set-Content $claude '{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo mine"}]}]}}'
function Msi($op, $f) { $p = Start-Process msiexec -ArgumentList $op, "`"$pwd\$f`"", '/qn', '/norestart', '/l*v', "$f$($op[1]).log" -PassThru; $null = $p.Handle; $p.WaitForExit(120000) | Out-Null; Write-Host "$op $f exit $($p.ExitCode)" }
function Show($w) { $t = Get-Content -Raw $claude; Write-Host "$w : app $(Test-Path $app), hooks $($t -like '*ember-app.exe*'), mine $($t -like '*echo mine*'), startup $((Get-Item $run).Property -contains 'Ember')" }
Msi '/i' '0.2.0.msi'
Start-Process $app -ArgumentList 'setup claude-code --write' -Wait
$p = Start-Process $app -ArgumentList 'apps add krita' -PassThru; $p.WaitForExit(60000) | Out-Null
Show 'published 0.2.0 after setup'
Msi '/i' '0.2.1.msi'; Show 'after update to 0.2.1'
Msi '/i' '0.2.2.msi'; Show 'after update to 0.2.2'
Msi '/x' '0.2.2.msi'; Show 'after uninstall'
Get-Content 0.2.2.msix.log | Select-String 'RemoveEmber' | Out-Host
