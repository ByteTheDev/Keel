# Installs a setup.exe silently, uses the installed keel, uninstalls it and checks that the
# user's PATH is back to what it was.
param([Parameter(Mandatory)][string]$Setup)
$ErrorActionPreference = 'Stop'
$app = Join-Path ([IO.Path]::GetTempPath()) "Keel install test $PID"
function Get-RawPath { (Get-Item HKCU:\Environment).GetValue('Path', '', 'DoNotExpandEnvironmentNames') }
function Invoke-Wait($Exe, $Arguments) {
    $p = Start-Process $Exe -ArgumentList $Arguments -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw "$Exe failed with exit code $($p.ExitCode)" }
}
$before = Get-RawPath
$silent = '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART'
# twice: the second run is an upgrade and must not add a second PATH entry
1..2 | ForEach-Object { Invoke-Wait $Setup ($silent + "/DIR=`"$app`"") }
try {
    $entries = @((Get-RawPath).Split(';') | Where-Object { $_ -eq "$app\bin" })
    if ($entries.Count -ne 1) { throw "expected one PATH entry, found $($entries.Count)" }
    & "$PSScriptRoot\smoke.ps1" "$app\bin\keel.exe"
} finally {
    Invoke-Wait "$app\unins000.exe" $silent
}
for ($i = 0; (Test-Path $app) -and $i -lt 20; $i++) { Start-Sleep -Milliseconds 500 }
if (Test-Path $app) { throw "uninstall left files: $((Get-ChildItem $app -Recurse | Select-Object -First 5).FullName)" }
if ((Get-RawPath).TrimEnd(';') -ne $before.TrimEnd(';')) { throw 'uninstall did not restore PATH' }
Write-Host 'ok: install, upgrade, run, uninstall'
