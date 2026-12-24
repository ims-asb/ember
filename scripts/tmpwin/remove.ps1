$ErrorActionPreference = 'Stop'
& $env:EMBER setup browser --remove; if ($LASTEXITCODE) { throw 'dry remove failed' }
if (-not (Test-Path HKCU:\Software\Mozilla\NativeMessagingHosts\dev.ember.host)) { throw 'dry run removed the key' }
& $env:EMBER setup all --remove --write; if ($LASTEXITCODE) { throw 'remove failed' }
foreach ($v in 'Google\Chrome', 'Chromium', 'Microsoft\Edge', 'Mozilla') {
  if (Test-Path "HKCU:\Software\$v\NativeMessagingHosts\dev.ember.host") { throw "key left for $v" }
}
if (Test-Path "$env:USERPROFILE\.ember\native-host-chrome.json") { throw 'manifest left' }
& $env:EMBER setup browser --remove
"removed cleanly"
