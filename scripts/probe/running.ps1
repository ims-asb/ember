. "$PSScriptRoot\common.ps1"
Try-It 'install' { & .\scripts\install.ps1 }
New-Item -ItemType Directory -Force "$env:USERPROFILE\.claude" | Out-Null
Try-It 'setup' { & $exe setup claude-code --write }
Try-It 'auto on' { foreach ($a in 'activity','hand-edits','hand-coding') { & $exe auto on $a } }
Try-It 'start with computer' { & $exe apps start }
Start-Sleep 6
Show-Ember
reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run | Out-Host
Try-It 'install again over a running one' { & .\scripts\install.ps1 }
Show-Ember
Try-It 'uninstall while running' { & .\scripts\uninstall.ps1 }
Start-Sleep 8
Show-Ember; Show-Path
reg query HKCU\Software\Microsoft\Windows\CurrentVersion\Run | Out-Host
Get-Content "$env:USERPROFILE\.claude\settings.json" | Out-Host
