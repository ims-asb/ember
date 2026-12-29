$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item built\ember.exe dist\ember-windows-x86_64.exe
$h = (Get-FileHash dist\ember-windows-x86_64.exe).Hash.ToLower()
[IO.File]::WriteAllText("$pwd\dist\SHA256SUMS", "$h  ember-windows-x86_64.exe`n")
Start-Process python -ArgumentList '-m','http.server','8099','--bind','127.0.0.1','-d','dist' -WindowStyle Hidden
Start-Sleep 3
$env:EMBER_DOWNLOAD_BASE = 'http://127.0.0.1:8099'
$env:EMBER_NO_SETUP = '1'
$bin = "$env:LOCALAPPDATA\Ember\bin"
$exe = "$bin\ember.exe"
function Try-It($what, [scriptblock]$b) {
  Write-Host "==== $what"
  try { & $b 2>&1 | ForEach-Object { "$_" } | Out-Host; Write-Host "---- $what : ended, last exit $LASTEXITCODE" }
  catch { Write-Host "---- $what : FAILED: $_" }
}
function Show-Ember { Get-Process | Where-Object { $_.ProcessName -like 'ember*' } | ForEach-Object { Write-Host "  running: $($_.Id) $($_.Path) started $($_.StartTime)" } ; if (Test-Path $bin) { Get-ChildItem $bin | ForEach-Object { Write-Host "  file: $($_.Name) $($_.Length) $($_.LastWriteTime)" } } else { Write-Host '  no bin folder' } }
function Show-Path { $k = Get-Item HKCU:\Environment; if ($k.GetValueNames() -contains 'Path') { Write-Host "  PATH kind=$($k.GetValueKind('Path')) raw=$($k.GetValue('Path',$null,'DoNotExpandEnvironmentNames'))" } else { Write-Host '  no user PATH' } }
