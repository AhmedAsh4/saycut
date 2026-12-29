# Remakes the .lib files for FFmpeg's DLLs with Microsoft's own tool. The ones an FFmpeg build comes with work too,
# but then Windows loads FFmpeg when Saycut starts instead of when a video opens.
param([string]$Folder = "vendor/ffmpeg")
$ErrorActionPreference = "Stop"
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$lib = & $vswhere -latest -products * -find "VC\Tools\MSVC\*\bin\Hostx64\x64\lib.exe" | Select-Object -Last 1
if (-not $lib) { throw "Install the Visual Studio C++ build tools first." }
Get-ChildItem "$Folder/lib/*.def" | ForEach-Object {
    $short = $_.BaseName -replace "-\d+$", ""
    & $lib /nologo "/def:$($_.FullName)" "/name:$($_.BaseName).dll" /machine:x64 "/out:$Folder/lib/$short.lib"
    if ($LASTEXITCODE) { throw "lib.exe failed for $($_.Name)" }
}
