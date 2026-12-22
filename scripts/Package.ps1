#Requires -Version 5.1
[CmdletBinding()]
param([string]$Version='0.1.0')
$ErrorActionPreference = 'Stop'
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw 'Use a numeric semantic version.' }
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).ProviderPath
$exe = Join-Path $root 'target\release\pc-control.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Build the release binary first.' }
$label = 'PCControl-' + $Version
$dist = Join-Path $root 'dist'
$null = New-Item -ItemType Directory -Path $dist -Force
Add-Type -AssemblyName System.IO.Compression.FileSystem
$common = @('README.md','docs/computer-use.md','docs/implementation.md','skills/pc-control/SKILL.md',
    'scripts/Setup.ps1','scripts/Initialize-Node.ps1','scripts/Install-Service.ps1','scripts/Uninstall-Service.ps1')
$source = @('Cargo.toml','Cargo.lock','rust-toolchain.toml','.cargo/config.toml','.gitignore',
    'scripts/Package.ps1','tests/two_nodes.rs','tests/Test-Scm.ps1')
$source += @(Get-ChildItem -LiteralPath (Join-Path $root 'src') -File -Filter '*.rs' | Sort-Object Name | ForEach-Object { 'src/' + $_.Name })
foreach ($flavor in @('windows-x64','source')) {
    $name = "$label-$flavor"
    $output = Join-Path $dist "$name.zip"
    if (Test-Path -LiteralPath $output) { throw "Package already exists: $output" }
    $stage = Join-Path $root ('target\package-' + [guid]::NewGuid().ToString('N'))
    $items = @($common)
    if ($flavor -eq 'source') { $items += $source } else { $items += 'pc-control.exe' }
    $hashes = foreach ($rel in $items) {
        $path = Join-Path $stage $rel
        $null = New-Item -Path (Split-Path -Parent $path) -ItemType Directory -Force
        $inputPath = if ($rel -eq 'pc-control.exe') { $exe } else { Join-Path $root $rel }
        [IO.File]::Copy($inputPath, $path, $false)
        (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() + '  ' + $rel
    }
    [IO.File]::WriteAllLines((Join-Path $stage 'SHA256SUMS.txt'),[string[]]$hashes,[Text.Encoding]::ASCII)
    [IO.Compression.ZipFile]::CreateFromDirectory($stage,$output,[IO.Compression.CompressionLevel]::Optimal,$false)
    $zip = [IO.Compression.ZipFile]::OpenRead($output)
    try {
        if ($zip.Entries.Count -ne ($items.Count + 1)) { throw 'Unexpected entry count' }
        foreach ($item in $zip.Entries) {
            $rel = $item.FullName.Replace('\','/')
            if ($rel -ne 'SHA256SUMS.txt' -and $items -cnotcontains $rel) { throw "Unexpected file: $rel" }
            $stream = $item.Open()
            try { $digest = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash } finally { $stream.Dispose() }
            if ($digest -ne (Get-FileHash -LiteralPath (Join-Path $stage $rel)).Hash) { throw "Corrupt entry: $rel" }
        }
    } finally { $zip.Dispose() }
    Get-FileHash -LiteralPath $output -Algorithm SHA256
}
