$ErrorActionPreference = 'Stop'
# A space and non-ASCII letters in the path, like some real user names.
$bin = Join-Path $env:RUNNER_TEMP ("Zo" + [char]0xEB + " " + [char]0x4F59 + " bin")
New-Item -ItemType Directory -Force $bin | Out-Null
Copy-Item target/release/ember.exe $bin
$ember = Join-Path $bin 'ember.exe'
foreach ($d in "$env:LOCALAPPDATA\Google\Chrome", "$env:LOCALAPPDATA\Chromium", "$env:LOCALAPPDATA\Microsoft\Edge", "$env:APPDATA\Mozilla") {
  New-Item -ItemType Directory -Force $d | Out-Null
}
& $ember event commit --project demo; if ($LASTEXITCODE) { throw 'event failed' }
& $ember setup browser; if ($LASTEXITCODE) { throw 'dry run failed' }
if (Test-Path HKCU:\Software\Google\Chrome\NativeMessagingHosts\dev.ember.host) { throw 'dry run wrote the registry' }
& $ember setup browser --write; if ($LASTEXITCODE) { throw 'setup failed' }
foreach ($v in 'Google\Chrome', 'Chromium', 'Microsoft\Edge', 'Mozilla') {
  reg query "HKCU\Software\$v\NativeMessagingHosts\dev.ember.host" /ve; if ($LASTEXITCODE) { throw "no key for $v" }
}
Get-Content -Encoding utf8 "$env:USERPROFILE\.ember\native-host-chrome.json"
"EMBER=$ember" | Out-File -Append -Encoding utf8 $env:GITHUB_ENV
