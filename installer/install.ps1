<#
Installs Keel on Windows: downloads the setup program of a release, checks its SHA-256 and runs
it silently for the current user.

  irm https://raw.githubusercontent.com/ByteTheDev/Keel/main/installer/install.ps1 | iex

Environment: KEEL_VERSION (e.g. v0.1.0; default: the latest release), KEEL_BASE_URL (another
place to download from). Uninstall from Settings > Apps, like any program.
#>
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $releases = 'https://github.com/ByteTheDev/Keel/releases'
    $base = if ($env:KEEL_BASE_URL) { $env:KEEL_BASE_URL }
            elseif ($env:KEEL_VERSION) { "$releases/download/$env:KEEL_VERSION" }
            else { "$releases/latest/download" }
    $name = 'keel-windows-x64-setup.exe'
    $dir = Join-Path ([IO.Path]::GetTempPath()) ('keel-' + [Guid]::NewGuid())
    New-Item -ItemType Directory $dir | Out-Null
    try {
        Write-Host "Downloading $base/$name"
        Invoke-WebRequest -UseBasicParsing "$base/$name" -OutFile "$dir\$name"
        Invoke-WebRequest -UseBasicParsing "$base/SHA256SUMS" -OutFile "$dir\SHA256SUMS"
        $want = Get-Content "$dir\SHA256SUMS" | ForEach-Object { if ($_ -match '^([0-9a-fA-F]{64})\s+\*?(.+)$' -and $Matches[2] -eq $name) { $Matches[1] } }
        $sha = [Security.Cryptography.SHA256]::Create()
        $stream = [IO.File]::OpenRead("$dir\$name")
        try { $got = [BitConverter]::ToString($sha.ComputeHash($stream)).Replace('-', '') } finally { $stream.Dispose() }
        if (-not $want -or $got -ne $want) { throw "checksum mismatch for $name; nothing was installed" }
        $p = Start-Process "$dir\$name" -ArgumentList '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART' -Wait -PassThru
        if ($p.ExitCode -ne 0) { throw "setup failed with exit code $($p.ExitCode)" }
    } finally {
        Remove-Item -Recurse -Force $dir
    }
    # this terminal too; new ones get it from the registry
    $bin = (Get-Item 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\{6C1B7C0B-6E0B-4C52-9B43-2B8E5D0B7F4E}_is1').GetValue('InstallLocation') + 'bin'
    if ($env:PATH.Split(';') -notcontains $bin) { $env:PATH += ";$bin" }
    Write-Host "Installed $(& "$bin\keel.exe" version) in $bin"
}
