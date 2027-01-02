$ErrorActionPreference = 'Stop'
# The Windows app and the ember command on one computer, then the app goes.
$app = "$env:ProgramFiles\Ember\ember-app.exe"
$claude = "$env:USERPROFILE\.claude\settings.json"
$cursor = "$env:USERPROFILE\.cursor\hooks.json"
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$dir = "$env:USERPROFILE\Zo" + [char]0xEB + " bin"
New-Item -ItemType Directory -Force $dir | Out-Null
$cli = "$dir\ember.exe"
Copy-Item second.exe $cli
function Msi($op, $f) { $p = Start-Process msiexec -ArgumentList $op, "`"$pwd\$f`"", '/qn', '/norestart' -PassThru; $null = $p.Handle; $p.WaitForExit(120000) | Out-Null; Write-Host "$op $f exit $($p.ExitCode)" }
function Count($f, $w) { if (Test-Path $f) { ([regex]::Matches([IO.File]::ReadAllText($f), [regex]::Escape($w))).Count } else { 0 } }
function Starts { $v = (Get-ItemProperty $run).Ember; if (!$v) { 'nothing' } elseif ($v -like "*$cli*") { 'the command' } elseif ($v -like '*ember-app.exe*') { 'the app' } else { "other: $v" } }
function Show($w) { Write-Host "$w : app $(Test-Path $app) | claude: command $(Count $claude 'ember.exe\" hook') app $(Count $claude 'ember-app.exe') mine $(Count $claude 'echo mine') | cursor: command $(Count $cursor 'ember.exe\" hook') app $(Count $cursor 'ember-app.exe') | startup runs $(Starts) | krita $(Count $control 'krita')" }
function Reset { Get-Process ember*, 'ember-app' -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $cli -or $_.Path -eq $app } | Stop-Process -Force; Set-Content $claude '{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo mine"}]}]}}'; if (Test-Path $cursor) { Remove-Item $cursor }; Remove-ItemProperty $run Ember -ErrorAction SilentlyContinue }
function RunApp($a) { $p = Start-Process $app -ArgumentList $a -PassThru; $p.WaitForExit(60000) | Out-Null }
function RunCli($a) { $p = Start-Process $cli -ArgumentList $a -PassThru -WindowStyle Hidden; $p.WaitForExit(60000) | Out-Null }
New-Item -ItemType Directory -Force (Split-Path $claude), (Split-Path $cursor) | Out-Null
$control = (Get-ChildItem $env:USERPROFILE -Recurse -Force -Filter control.json -ErrorAction SilentlyContinue | Select-Object -First 1).FullName
Write-Host "choices are in $control"

Write-Host '== 1: the command runs Claude Code, the app runs Cursor and starts with Windows'
Reset; Msi '/i' '0.2.2.msi'
RunCli 'setup claude-code --write'; RunApp 'setup cursor --write'; RunApp 'apps add krita'
Show 'before'; Msi '/x' '0.2.2.msi'; Show 'after'

Write-Host '== 2: the command runs both and starts with Windows'
Reset; Msi '/i' '0.2.2.msi'
RunCli 'setup claude-code --write'; RunCli 'setup cursor --write'; RunCli 'apps add krita'
Show 'before'; Msi '/x' '0.2.2.msi'; Show 'after'

Write-Host '== 3: the command was deleted by hand, and its hooks are still there'
Reset; Msi '/i' '0.2.2.msi'
RunCli 'setup claude-code --write'; RunApp 'setup cursor --write'; RunApp 'apps add krita'
Get-Process ember -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $cli } | Stop-Process -Force; Start-Sleep 2
Remove-Item $cli
Show 'before'; Msi '/x' '0.2.2.msi'; Show 'after'
