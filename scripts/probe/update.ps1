. "$PSScriptRoot\common.ps1"
foreach ($v in 'v0.1.0','v0.1.1','v0.1.2','v0.1.3') {
  Write-Host "######## $v"
  $u = Join-Path $env:RUNNER_TEMP "User $v"; New-Item -ItemType Directory -Force "$u\.claude","$u\.cursor","$u\bin","$u\proj" | Out-Null
  $env:USERPROFILE = $u; Remove-Item Env:HOME -ErrorAction SilentlyContinue
  $e = "$u\bin\ember.exe"
  Invoke-WebRequest -UseBasicParsing "https://github.com/ims-asb/ember/releases/download/$v/ember-windows-x86_64.exe" -OutFile $e
  Try-It "$v setup" { & $e setup all --write }
  Try-It "$v event" { & $e event human_edit --project proj }
  if ($v -ne 'v0.1.0' -and $v -ne 'v0.1.1') { Try-It "$v auto on" { foreach ($a in "activity","hand-edits","hand-coding") { & $e auto on $a } }; Try-It "$v apps start" { & $e apps start }; Start-Sleep 5 }
  $bin = "$u\bin"; Show-Ember
  Try-It "$v update" { & $e update }
  Show-Ember
  Try-It "$v new version" { & $e --version; & $e verify; & $e doctor }
  Show-Ember
  # Put the old one back with whatever still runs, and update once more.
  Move-Item "$u\bin\ember.exe" "$u\bin\new.exe"; Invoke-WebRequest -UseBasicParsing "https://github.com/ims-asb/ember/releases/download/$v/ember-windows-x86_64.exe" -OutFile $e
  Try-It "$v second update" { & $e update }
  Show-Ember
  Copy-Item -Force $pwd\built\ember.exe "$u\bin\main.exe"
  Try-It "$v main reads its data" { & "$u\bin\main.exe" verify; & "$u\bin\main.exe" setup all --write; & "$u\bin\main.exe" report }
  Get-Process | Where-Object { $_.Path -like "$u*" } | Stop-Process -Force
}
