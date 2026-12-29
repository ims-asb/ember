$ErrorActionPreference = 'Stop'
$app = "$env:ProgramFiles\Ember\ember-app.exe"
$claude = "$env:USERPROFILE\.claude\settings.json"
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
New-Item -ItemType Directory -Force (Split-Path $claude) | Out-Null
Set-Content $claude '{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo mine"}]}]}}'
function Msi($op, $f) { $p = Start-Process msiexec -ArgumentList $op, "`"$pwd\$f`"", '/qn', '/norestart', '/l*v', "$f$($op[1]).log" -PassThru; $null = $p.Handle; $p.WaitForExit(120000) | Out-Null; Write-Host "$op $f exit $($p.ExitCode)" }
function Show($w) { $t = Get-Content -Raw $claude; Write-Host "$w : app $(Test-Path $app), hooks $($t -like '*ember-app.exe*'), mine $($t -like '*echo mine*'), startup $((Get-Item $run).Property -contains 'Ember')" }
Msi '/i' '0.1.4.msi'
Start-Process $app -ArgumentList 'setup claude-code --write' -Wait
Set-ItemProperty $run Ember "`"$app`" apps start"
Show 'after setup'
Msi '/i' '0.1.5.msi'; Show 'after update'
Msi '/x' '0.1.5.msi'; Show 'after uninstall'
# Someone else's startup entry (the command line one) stays.
Msi '/i' '0.1.4.msi'; Set-ItemProperty $run Ember '"C:\Users\x\ember.exe" apps start'
Msi '/x' '0.1.4.msi'; Show 'after uninstall with another startup entry'
Get-Content 0.1.5.msix.log | Select-String 'RemoveEmber|WixQuietExec|CAQuietExec' | Out-Host
