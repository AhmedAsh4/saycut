# Puts everything Saycut needs into dist/Saycut, checks that nothing is missing, then makes the zip and the installer.
# The model isn't in either: the installer asks which one to download.
# Needs `cargo build --release` and vendor/ffmpeg. The installer needs Inno Setup 6.
#Requires -Version 7
$ErrorActionPreference = "Stop"
Set-Location "$PSScriptRoot/.."
$version = (cargo metadata --format-version 1 --no-deps | ConvertFrom-Json).packages[0].version
$dist = "dist"
$to = "$dist/Saycut"
if (Test-Path $to) { Remove-Item -Recurse $to }
$notices = New-Item -ItemType Directory "$to/licenses"

Copy-Item target/release/saycut.exe, target/release/saycut-app.exe $to
Copy-Item vendor/ffmpeg/bin/*.dll $to
Copy-Item target/release/llama.dll, target/release/ggml*.dll $to

$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -property installationPath
$runtimes = Get-ChildItem "$vs/VC/Redist/MSVC/*/x64/*/*.dll"
$dumpbin = Get-ChildItem "$vs/VC/Tools/MSVC/*/bin/Hostx64/x64/dumpbin.exe" | Select-Object -Last 1

# Every library each file asks for has to be in the folder or be part of Windows. Microsoft's C++ runtime isn't,
# although a computer that builds software always has it.
$queue = [System.Collections.Queue]::new(@(Get-ChildItem $to -File | Where-Object Extension -in .exe, .dll))
$missing = @()
while ($queue.Count) {
    $file = $queue.Dequeue()
    $names = & $dumpbin /nologo /dependents $file.FullName | Where-Object { $_ -match "^\s+(\S+\.dll)\s*$" } | ForEach-Object { $Matches[1] }
    foreach ($name in $names) {
        if ((Test-Path "$to/$name") -or $name -like "api-ms-win-*" -or $name -like "ext-ms-*") { continue }
        $runtime = $runtimes | Where-Object Name -eq $name | Select-Object -Last 1
        if ($runtime) {
            $queue.Enqueue((Copy-Item $runtime $to -PassThru))
        } elseif (-not (Test-Path "$env:WINDIR/System32/$name")) {
            $missing += "$($file.Name) needs $name"
        }
    }
}
if ($missing) { throw ($missing -join "`n") }

Copy-Item LICENSE "$notices/Saycut-LICENSE.txt"
(Get-Content licenses/README.txt -Raw).Replace("@FFMPEG@", (Get-Content vendor/ffmpeg/version.txt)) | Set-Content "$notices/README.txt"
Copy-Item licenses/Gemma-*.txt, licenses/LAME-LGPLv2.txt $notices
Copy-Item crates/app/fonts/Inter-LICENSE.txt $notices
Copy-Item vendor/ffmpeg/COPYING.LGPLv2.1 "$notices/FFmpeg-LGPLv2.1.txt"
Copy-Item vendor/ffmpeg/configuration.txt "$notices/FFmpeg-configuration.txt"
Copy-Item -Recurse vendor/ffmpeg/parts "$notices/FFmpeg-parts"

# The notices of every Rust library in the programs, each different text once.
$used = cargo tree --locked --workspace -e normal --target x86_64-pc-windows-msvc --prefix none --format "{p}" |
    ForEach-Object { ($_ -split " ")[0..1] -join " " } | Sort-Object -Unique
$packages = (cargo metadata --locked --format-version 1 | ConvertFrom-Json).packages |
    Where-Object { $_.source -and "$($_.name) v$($_.version)" -in $used }
$texts = [ordered]@{}
foreach ($package in $packages) {
    $folder = Split-Path $package.manifest_path
    $files = @(Get-ChildItem $folder -File | Where-Object Name -match "^(licen[cs]e|copying|notice|unlicense)")
    if ($package.name -eq "llama-cpp-sys-2") { $files += Get-ChildItem "$folder/llama.cpp" -Recurse -File -Filter "LICENSE*" }
    $found = if ($files) { $files | ForEach-Object { (Get-Content $_ -Raw).Trim() } } else { "License: $($package.license)`n$($package.repository)" }
    foreach ($text in $found) { $texts[$text] = @($texts[$text]) + "$($package.name) $($package.version)" | Where-Object { $_ } }
}
$texts.GetEnumerator() | ForEach-Object { "=" * 80; ($_.Value | Select-Object -Unique) -join ", "; "=" * 80; $_.Key; "" } |
    Set-Content "$notices/Rust-and-llama.cpp-notices.txt"
"$($packages.Count) Rust libraries, $($texts.Count) different notices"

$zip = "$dist/Saycut-$version-windows-x64.zip"
if (Test-Path $zip) { Remove-Item $zip }
tar -a -cf $zip -C $dist Saycut
if ($LASTEXITCODE) { throw "The zip failed." }
$inno = "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe"
if (Test-Path $inno) {
    & $inno /Qp "/DVersion=$version" installer/saycut.iss
    if ($LASTEXITCODE) { throw "The installer failed." }
} else {
    "No installer: Inno Setup 6 isn't here."
}
Get-ChildItem $to -File | Sort-Object Length -Descending | Format-Table @{ n = "MB"; e = { "{0:n1}" -f ($_.Length / 1MB) } }, Name
Get-ChildItem $dist -File | Format-Table @{ n = "MB"; e = { "{0:n1}" -f ($_.Length / 1MB) } }, Name
