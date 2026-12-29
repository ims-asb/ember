. "$PSScriptRoot\common.ps1"
Try-It 'install' { & .\scripts\install.ps1 }
$u = Join-Path $env:RUNNER_TEMP ("Zo" + [char]0xEB + " " + [char]0x674E)
New-Item -ItemType Directory -Force "$u\.claude","$u\.cursor","$u\.config\opencode\plugins","$u\proj" | Out-Null
$env:USERPROFILE = $u; Remove-Item Env:HOME -ErrorAction SilentlyContinue
# Windows PowerShell's > writes UTF-16.
'{"theme":"dark","permissions":{"allow":["Bash(ls)"]}}' > "$u\.claude\settings.json"
'// mine' | Set-Content "$u\.config\opencode\plugins\ember.js"
Try-It 'setup over a UTF-16 file' { & $exe setup claude-code --write }
Get-ChildItem "$u\.claude" | Out-Host
Get-Content -Encoding UTF8 "$u\.claude\settings.json" | Select-Object -First 14 | Out-Host
# A copy of ember under that folder, hooks run the ways tools run them.
New-Item -ItemType Directory -Force "$u\bin" | Out-Null; Copy-Item $exe "$u\bin\ember.exe"
Try-It 'setup cursor' { & "$u\bin\ember.exe" setup cursor --write }
Try-It 'setup claude' { & "$u\bin\ember.exe" setup claude-code --write }
Try-It 'uninstall' { $env:EMBER_INSTALL_DIR = "$u\bin"; & .\scripts\uninstall.ps1 }
Get-ChildItem -Recurse "$u" | ForEach-Object { Write-Host $_.FullName }
