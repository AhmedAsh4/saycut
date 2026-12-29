# Installs quietly, uses what was installed the way a new computer would, and takes it off again.
#Requires -Version 7
param([Parameter(Mandatory)][string]$Video)
$ErrorActionPreference = "Stop"
$app = "$env:LOCALAPPDATA\Programs\Saycut"
if (Test-Path $app) { throw "Saycut is already installed here. This would take it off." }
$setup = Get-ChildItem "$PSScriptRoot/../dist/Saycut-*-setup.exe" | Select-Object -Last 1
$before = [Environment]::GetEnvironmentVariable("Path", "User")
Start-Process $setup.FullName "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART" -Wait
$path = [Environment]::GetEnvironmentVariable("Path", "User")
if (";$path;" -notlike "*;$app;*") { throw "Not on the PATH: $path" }
# Only what every Windows has, so a library that is only on this computer is noticed.
$env:Path = "$env:WINDIR\System32;$env:WINDIR;$app"
$made = Join-Path ([IO.Path]::GetTempPath()) "saycut-try.mp4"
saycut $Video "cut the first 2 seconds and make it vertical" -o $made --json
if ($LASTEXITCODE) { throw "The installed program failed with $LASTEXITCODE." }
Get-ChildItem "$app/licenses" -Recurse -File | Format-Table Length, Name
Start-Process "$app\unins000.exe" "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART" -Wait
Start-Sleep 3
if (Test-Path "$app\saycut.exe") { throw "It is still there." }
$after = [Environment]::GetEnvironmentVariable("Path", "User")
if ("$after".Trim(";") -ne "$before".Trim(";")) { throw "The PATH was '$before' and is now '$after'." }
"Installed, ran and removed."
