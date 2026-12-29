. "$PSScriptRoot\common.ps1"
Show-Path
Set-ItemProperty HKCU:\Environment -Name Path -Type ExpandString -Value '%USERPROFILE%\tools;%LOCALAPPDATA%\Microsoft\WindowsApps;C:\plain'
Show-Path
Try-It 'install' { & .\scripts\install.ps1 }
Show-Path
Try-It 'uninstall' { & .\scripts\uninstall.ps1 }
Show-Path
