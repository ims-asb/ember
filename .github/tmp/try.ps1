$ErrorActionPreference = 'Continue'
New-Item -ItemType Directory -Force shots, "$env:USERPROFILE\.claude", "$env:TEMP\proj" | Out-Null
"--- install.ps1"
& ./scripts/install.ps1 *>&1
$env:Path = [Environment]::GetEnvironmentVariable('Path','User') + ';' + $env:Path
Get-Command ember | Format-List Source
"--- cli"
Push-Location "$env:TEMP\proj"
foreach ($c in @('pause','resume','doctor','status','report','receipt','setup all')) { "> ember $c"; & ember $c.Split(' ') 2>&1; "[exit $LASTEXITCODE]" }
Pop-Location
"--- app"
$base = 'https://github.com/ims-asb/ember/releases/latest/download'
Invoke-WebRequest "$base/ember-app-windows-x86_64.msi" -OutFile app.msi
(Start-Process msiexec -ArgumentList '/i',"`"$PWD\app.msi`"",'/qn','/norestart' -Wait -PassThru).ExitCode
$env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--remote-debugging-port=9222'
$gui = Start-Process "$env:ProgramFiles\Ember\ember-app.exe" -PassThru
Start-Sleep 8
npm install --no-save --silent playwright-core@1.56.0 2>&1
node .github/tmp/drive.mjs 2>&1
"app still running: $(-not $gui.HasExited)"
Get-Content "$env:USERPROFILE\.claude\settings.json"
