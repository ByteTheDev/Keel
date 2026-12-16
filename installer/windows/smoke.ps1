# Checks that a keel.exe works with no compiler or tool of the machine in reach.
param([Parameter(Mandatory)][string]$Keel)
$ErrorActionPreference = 'Stop'
$dir = (New-Item -ItemType Directory (Join-Path ([IO.Path]::GetTempPath()) "keel smoke $PID")).FullName
$saved = @{}
foreach ($v in 'PATH', 'CC', 'KEEL_CC', 'KEEL_CACHE') { $saved[$v] = [Environment]::GetEnvironmentVariable($v) }
try {
    $env:PATH = "$env:SystemRoot\System32"
    $env:CC = $null
    $env:KEEL_CC = $null
    $env:KEEL_CACHE = "$dir\cache"
    Set-Content "$dir\hi.kl" 'for i in 3 { print("hi", i) }'
    Set-Content "$dir\sql.kl" @'
d := db.open(":memory:")?
d.exec("CREATE TABLE t(n INTEGER)", [])?
d.exec("INSERT INTO t VALUES (41), (1)", [])?
print(d.one("SELECT sum(n) AS s FROM t", [])?.int("s"))
'@
    foreach ($case in @('hi', "hi 0|hi 1|hi 2"), @('sql', '42')) {
        $got = (& $Keel run "$dir\$($case[0]).kl") -join '|'
        if ($LASTEXITCODE -ne 0 -or $got -ne $case[1]) { throw "$($case[0]).kl: exit $LASTEXITCODE, output '$got'" }
    }
    Write-Host "ok: $(& $Keel version)"
} finally {
    foreach ($v in $saved.Keys) { [Environment]::SetEnvironmentVariable($v, $saved[$v]) }
    Remove-Item -Recurse -Force $dir
}
