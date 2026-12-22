#Requires -Version 5.1
[CmdletBinding()]
param([string]$Version='0.3.0')
$ErrorActionPreference = 'Stop'
if ($Version -notmatch '^\d+\.\d+\.\d+$') { throw 'Use a numeric semantic version.' }
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).ProviderPath
$exe = Join-Path $root 'target\release\air-desk.exe'
if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Build the release binary first.' }
$label = 'AirDesk-' + $Version
$dist = Join-Path $root 'dist'
$null = New-Item -ItemType Directory -Path $dist -Force
Add-Type -AssemblyName System.IO.Compression.FileSystem
$common = @('README.md','docs/computer-use.md','docs/implementation.md','docs/files.md','docs/wake.md','docs/testbed.md',
    'docs/performance.md','docs/validation.md','skills/air-desk/SKILL.md','skills/air-desk/agents/openai.yaml',
    'scripts/Setup.ps1','scripts/Initialize-Node.ps1','scripts/Install-Service.ps1','scripts/Uninstall-Service.ps1')
$source = @('Cargo.toml','Cargo.lock','rust-toolchain.toml','.cargo/config.toml','.gitignore',
    'build.rs','assets/AirDesk.ico','assets/AirDesk.rc','windows/AirDeskForm.cs','tests/Test-Icons.ps1',
    'installer/Build.ps1','installer/AirDeskSetup.cs','installer/WakeStartup.cs','installer/setup.manifest',
    'tests/Test-WakeStartup.ps1',
    'scripts/Package.ps1','tests/two_nodes.rs','tests/parallel.rs','tests/Test-Scm.ps1')
# Keep each module's original path. src may contain several nested mod.rs files.
$source += @(Get-ChildItem -LiteralPath (Join-Path $root 'src') -Recurse -File -Filter '*.rs' |
    Sort-Object FullName | ForEach-Object { $_.FullName.Substring($root.Length + 1).Replace('\','/') })
foreach ($folder in @('files','wake')) {
    $source += @(Get-ChildItem -LiteralPath (Join-Path $root $folder) -File |
        Where-Object { $_.Extension -in @('.cs','.ps1') } | Sort-Object FullName |
        ForEach-Object { $_.FullName.Substring($root.Length + 1).Replace('\','/') })
}
$binaries = [ordered]@{
    'air-desk.exe' = $exe
    'AirDesk-Files.exe' = Join-Path $dist 'AirDesk-Files.exe'
    'AirDesk-Skill.exe' = Join-Path $dist 'AirDesk-Skill.exe'
    'skills/air-desk/scripts/AirDeskAI.exe' = Join-Path $root 'target\wake\AirDeskAI.exe'
}
foreach ($inputPath in $binaries.Values) {
    if (-not (Test-Path -LiteralPath $inputPath -PathType Leaf)) {
        throw "Build the release binary, Files and Skill before packaging. Missing file: $inputPath"
    }
}
foreach ($flavor in @('windows-x64','source')) {
    $name = "$label-$flavor"
    $output = Join-Path $dist "$name.zip"
    if (Test-Path -LiteralPath $output) { throw "Package already exists: $output" }
    $stage = Join-Path $root ('target\package-' + [guid]::NewGuid().ToString('N'))
    $items = @($common)
    if ($flavor -eq 'source') { $items += $source } else { $items += @($binaries.Keys) }
    $hashes = foreach ($rel in $items) {
        $path = Join-Path $stage $rel
        $null = New-Item -Path (Split-Path -Parent $path) -ItemType Directory -Force
        $inputPath = if ($binaries.Contains($rel)) { $binaries[$rel] } else { Join-Path $root $rel }
        [IO.File]::Copy($inputPath, $path, $false)
        (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLowerInvariant() + '  ' + $rel
    }
    if ($flavor -eq 'windows-x64') {
        # Both installation routes must ship identical skill files. A tests-only
        # rebuild may have replaced the CLI since the GUI embedded its copy.
        $app = [Reflection.Assembly]::Load([IO.File]::ReadAllBytes((Join-Path $stage 'AirDesk-Skill.exe')))
        foreach ($part in @('SKILL.md','agents/openai.yaml','scripts/AirDeskAI.exe')) {
            $stream = $app.GetManifestResourceStream('AirDesk.' + [IO.Path]::GetFileName($part))
            if ($null -eq $stream) { throw "Missing embedded skill file: $part" }
            try { $digest = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash }
            finally { $stream.Dispose() }
            if ($hashes -cnotcontains ($digest.ToLowerInvariant() + '  skills/air-desk/' + $part)) {
                throw "Rebuild AirDesk-Skill.exe to include the current $part."
            }
        }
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
