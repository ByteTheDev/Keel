<#
Builds dist\keel-windows-x64-setup.exe: keel.exe plus a trimmed C toolchain, so the
installed compiler needs nothing else. Requires Rust; everything else is downloaded (pinned by
hash) into -Cache.

  pwsh installer/windows/build.ps1
#>
param(
    [string]$Cache = (Join-Path $PSScriptRoot '..\..\compiler\target\installer-cache'),
    [string]$Out = (Join-Path $PSScriptRoot '..\..\dist')
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$Cache = (New-Item -ItemType Directory -Force $Cache).FullName
$Out = (New-Item -ItemType Directory -Force $Out).FullName

function Get-Pinned($Name, $Url, $Sha256) {
    $file = Join-Path $Cache $Name
    if (-not (Test-Path $file)) { Invoke-WebRequest $Url -OutFile $file }
    if ((Get-FileHash $file -Algorithm SHA256).Hash -ne $Sha256) {
        Remove-Item $file
        throw "checksum mismatch: $Url"
    }
    $file
}
function Invoke-Checked($Exe) {
    & $Exe @args
    if ($LASTEXITCODE -ne 0) { throw "$Exe failed with exit code $LASTEXITCODE" }
}
function Reset-Dir($Dir) {
    if (Test-Path $Dir) { Remove-Item -Recurse -Force $Dir }
    (New-Item -ItemType Directory $Dir).FullName
}

$w64 = Get-Pinned 'w64devkit-2.12.1.exe' 'https://github.com/skeeto/w64devkit/releases/download/v2.12.1/w64devkit-x64-2.12.1.7z.exe' '4b83a2d99084cd47a63d7845cfcf6cb21423a2b941ef59f7b17d152d82e3333a'
$sqlite = Get-Pinned 'sqlite-3550000.zip' 'https://www.sqlite.org/2026/sqlite-amalgamation-3550000.zip' 'c3408626159420e3096ff78825648787eb92e3e1250ecbae1ea096cfeb1fd782'
$inno = Get-Pinned 'innosetup-7.1.1.zip' 'https://www.nuget.org/api/v2/package/Tools.InnoSetup/7.1.1' '116cc1548c861f2f9bb9aef9b3017ed834e49804b6435853a8b6ba2e8f76ba67'

Write-Host '== keel.exe'
# a static C runtime: no Visual C++ redistributable needed
$env:RUSTFLAGS = '-C target-feature=+crt-static'
try {
    Invoke-Checked cargo build --release --locked --manifest-path "$root\compiler\Cargo.toml" --target-dir "$root\compiler\target\installer"
} finally { Remove-Item Env:RUSTFLAGS }
$keel = "$root\compiler\target\installer\release\keel.exe"
$version = (& $keel version).Split(' ')[1]

Write-Host '== toolchain'
$src = Reset-Dir "$Cache\w64devkit"
# a self-extracting archive; it is a GUI program, so PowerShell must be told to wait
$p = Start-Process $w64 -ArgumentList '-y', "-o`"$src`"" -Wait -PassThru
if ($p.ExitCode -ne 0) { throw "extracting w64devkit failed with exit code $($p.ExitCode)" }
$kit = "$src\w64devkit"
$stage = Reset-Dir "$Cache\stage"
$tc = (New-Item -ItemType Directory "$stage\toolchain").FullName
# C only: no C++, Fortran, 32-bit libraries, debugger or editors
New-Item -ItemType Directory "$tc\bin" | Out-Null
foreach ($t in 'gcc', 'as', 'ld', 'ar') { Copy-Item "$kit\bin\$t.exe" "$tc\bin" }
Copy-Item -Recurse "$kit\include", "$kit\lib", "$kit\libexec" $tc
$gcc = (Get-ChildItem "$tc\lib\gcc\x86_64-w64-mingw32" -Directory).FullName
$gccx = (Get-ChildItem "$tc\libexec\gcc\x86_64-w64-mingw32" -Directory).FullName
Remove-Item -Recurse -Force "$gcc\32", "$gcc\include\c++"
Get-ChildItem $gcc -Recurse -File | Where-Object Name -Match 'stdc\+\+|supc\+\+|gfortran|caf_|libgomp' | Remove-Item
Get-ChildItem $gccx -File | Where-Object Name -NotMatch '^(cc1|collect2|lto-wrapper|liblto_plugin)\.' | Remove-Item
Get-ChildItem "$tc\lib" -File | Where-Object Name -Match 'apiset|onecore|nanosrv|windowscore|mincore|windowsapp' | Remove-Item
Copy-Item "$kit\COPYING.MinGW-w64-runtime.txt", "$kit\VERSION.txt", "$PSScriptRoot\NOTICE.txt" $tc

Write-Host '== sqlite'
$sq = Reset-Dir "$Cache\sqlite"
Expand-Archive $sqlite $sq
$sq = (Get-ChildItem $sq -Directory).FullName
$path = $env:PATH
$env:PATH = "$tc\bin;$env:SystemRoot\System32"
try {
    Invoke-Checked "$tc\bin\gcc.exe" -O2 -DSQLITE_OMIT_LOAD_EXTENSION -c "$sq\sqlite3.c" -o "$sq\sqlite3.o"
    Invoke-Checked "$tc\bin\ar.exe" rcs "$tc\lib\libsqlite3.a" "$sq\sqlite3.o"
} finally { $env:PATH = $path }
Copy-Item "$sq\sqlite3.h" "$tc\include"

New-Item -ItemType Directory "$stage\bin" | Out-Null
Copy-Item $keel "$stage\bin"
Copy-Item "$root\LICENSE" "$stage\LICENSE.txt"
Copy-Item "$root\AGENT_GUIDE.md", "$root\SPEC.md" $stage
New-Item -ItemType Directory "$stage\examples" | Out-Null
Copy-Item "$root\examples\*.kl" "$stage\examples"

Write-Host '== smoke test (nothing but the staged files on PATH)'
& "$PSScriptRoot\smoke.ps1" "$stage\bin\keel.exe"

Write-Host '== setup.exe'
$iss = Reset-Dir "$Cache\inno"
Expand-Archive $inno $iss
Invoke-Checked "$iss\tools\ISCC.exe" /Q "/DVersion=$version" "/DStage=$stage" "/O$Out" "$PSScriptRoot\keel.iss"
$setup = "$Out\keel-windows-x64-setup.exe"
Write-Host ('{0} ({1:n0} MB)' -f $setup, ((Get-Item $setup).Length / 1MB))
