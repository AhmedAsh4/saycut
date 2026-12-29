# Installs quietly, with one model and then another, uses what was installed the way a new computer would, and takes it off again.
#Requires -Version 7
param([Parameter(Mandatory)][string]$Video)
$ErrorActionPreference = "Stop"
$app = "$env:LOCALAPPDATA\Programs\Saycut"
if (Test-Path $app) { throw "Saycut is already installed here. This would take it off." }
$setup = Get-ChildItem "$PSScriptRoot/../dist/Saycut-*-setup.exe" | Select-Object -Last 1
$before = [Environment]::GetEnvironmentVariable("Path", "User")
function Install([int]$Model, [string]$Expected) {
    $time = Measure-Command {
        $done = Start-Process $setup.FullName "/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /MODEL=$Model" -Wait -PassThru
        if ($done.ExitCode) { throw "The installer failed with $($done.ExitCode)." }
    }
    $models = (Get-ChildItem "$app/*.gguf").Name
    if ("$models" -ne $Expected) { throw "Wanted $Expected and found '$models'." }
    "{0} in {1:n0} s" -f $Expected, $time.TotalSeconds
}
Install 1 "saycut-270m-Q8_0.gguf"
Install 0 "saycut-270m-Q4_K_M.gguf"
# The same again, as an update would. The model is already there.
Install 0 "saycut-270m-Q4_K_M.gguf"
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
$left = Get-ChildItem $app -Recurse -File -ErrorAction Ignore
if ($left) { throw "Still there: $left" }
$after = [Environment]::GetEnvironmentVariable("Path", "User")
if ("$after".Trim(";") -ne "$before".Trim(";")) { throw "The PATH was '$before' and is now '$after'." }
"Installed, ran and removed."
