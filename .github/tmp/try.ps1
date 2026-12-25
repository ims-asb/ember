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
foreach ($root in 'HKLM','HKCU') {
  $key = "${root}:\Software\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments"
  New-Item $key -Force | Out-Null
  New-ItemProperty $key -Name 'ember-app.exe' -Value '--remote-debugging-port=9222' -Force | Out-Null
}
$gui = Start-Process "$env:ProgramFiles\Ember\ember-app.exe" -PassThru
Start-Sleep 8
npm install --no-save --silent playwright-core@1.56.0 2>&1
Get-CimInstance Win32_Process -Filter "name='msedgewebview2.exe'" | Select-Object -First 1 -ExpandProperty CommandLine
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
$r = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
$bmp = New-Object System.Drawing.Bitmap $r.Width,$r.Height
[System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen(0,0,0,0,$bmp.Size)
$bmp.Save("$PWD\shots\0-desktop.png")
node .github/tmp/drive.mjs 2>&1
"app still running: $(-not $gui.HasExited)"
Get-Content "$env:USERPROFILE\.claude\settings.json"
