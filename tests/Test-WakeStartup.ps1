#Requires -Version 5.1
# Exercise only the installer's path-injected helpers. Never launch the installer or Wake.
[CmdletBinding()]
param([ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version = '0.3.0')
$ErrorActionPreference = 'Stop'
if (-not [Environment]::Is64BitProcess -or [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    throw 'Use x64 powershell.exe -STA -File tests\Test-WakeStartup.ps1'
}
$root = Split-Path -Parent $PSScriptRoot
$setup = Join-Path $root "dist\AirDesk-Setup-$Version.exe"
Add-Type -AssemblyName System.IO.Compression
Add-Type -AssemblyName System.IO.Compression.FileSystem
$assembly = [Reflection.Assembly]::Load([IO.File]::ReadAllBytes($setup))
Add-Type -AssemblyName System.Windows.Forms
$launcher = [Activator]::CreateInstance($assembly.GetType('Launcher', $true), $true)
try {
    $login = $launcher.Controls.Find('startAtLogin', $true)
    if ($login.Count -ne 1 -or $login[0] -isnot [Windows.Forms.CheckBox] -or
        !$login[0].Enabled -or !$login[0].Checked) { throw 'Missing default login option' }
    $login[0].Checked = $false
    if ($login[0].Checked) { throw 'Cannot deselect login option' }
    Write-Output 'PASS Setup login option default and deselection'
} finally { $launcher.Dispose() }
$flags = [Reflection.BindingFlags]'Static,Public,NonPublic'
$compatible = $assembly.GetType('UserSetup', $true).GetMethod('CompatibleService', $flags)
$oldBuilds = @('3f64ca0fd7ab864f0fbe8be0524a690586044404ecc9e9d13526315d1a94643b',
    'e29d01063d1e24a4e69ed91dfeb59fa8fad36538178d89ebc6e79cde7b2a0d94')
foreach ($digest in $oldBuilds) {
    if (!$compatible.Invoke($null, @($digest, [string[]]@()))) { throw 'Missing compatible 0.3.0 build' }
}
$skill = $assembly.GetType('UserSetup', $true).GetMethod('Skill', $flags)
$register = $assembly.GetType('WakeStartup', $true).GetMethod('Register', $flags)

function Assert-Rejected([string]$Case, [scriptblock]$Action) {
    try { $null = & $Action }
    catch {
        if ($_.Exception.GetBaseException() -is [IO.IOException]) { return }
        throw
    }
    throw "Expected installer to refuse $Case"
}

function Assert-Digest([string]$Path, [string]$Expected) {
    if ((Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Expected) {
        throw "Unexpected contents at $Path"
    }
}

# Never recurse through a junction, including a test junction left by an earlier failure.
function Remove-TestTree([string]$Path) {
    if ([IO.File]::GetAttributes($Path) -band [IO.FileAttributes]::ReparsePoint) {
        throw "Refusing cleanup of redirected path $Path"
    }
    foreach ($item in Get-ChildItem -LiteralPath $Path -Force) {
        if ($item.PSIsContainer) { Remove-TestTree $item.FullName }
        else { [IO.File]::Delete($item.FullName) }
    }
    [IO.Directory]::Delete($Path)
}

$temp = [IO.Path]::GetFullPath([IO.Path]::GetTempPath())
$scratch = Join-Path $temp ('AirDesk Wake Test ' + [guid]::NewGuid().ToString('N'))
# Reflection on .NET Framework needs raw strings without the PSObject wrapper.
$codex = [IO.Path]::Combine($scratch, '.codex')
$withoutWake = [IO.Path]::Combine($scratch, 'opt-out\.codex')
$exe = [IO.Path]::Combine($scratch, 'air-desk.exe')
$localData = [IO.Path]::Combine($scratch, 'Local')
$startup = [IO.Path]::Combine($scratch, 'Startup')
$programs = Join-Path $localData 'Programs'
$wake = Join-Path $programs 'AirDesk\AirDesk-Skill.exe'
$link = Join-Path $startup 'AirDesk Wake.lnk'
$null = New-Item -ItemType Directory -Path $scratch
try {
    $null = New-Item -ItemType Directory -Path $localData
    [IO.File]::WriteAllText($exe, 'unrelated service')
    Assert-Rejected 'an unrecognized service' { $skill.Invoke($null, @($codex, $exe, $true)) }
    if (Test-Path -LiteralPath $codex) { throw 'Service mismatch left a partial skill' }
    [IO.File]::Delete($exe)

    # Extract only the service fixture. Compare installed bytes directly to the embedded ZIP.
    $files = @('skills/air-desk/SKILL.md', 'skills/air-desk/agents/openai.yaml',
        'skills/air-desk/scripts/AirDeskAI.exe')
    $expected = @{}
    $stream = $assembly.GetManifestResourceStream('AirDesk.Payload')
    try {
        $zip = [IO.Compression.ZipArchive]::new($stream, [IO.Compression.ZipArchiveMode]::Read)
        try {
            foreach ($entry in $zip.Entries) {
                $name = $entry.FullName.Replace('\', '/')
                if ($name -eq 'air-desk.exe') {
                    [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, $exe)
                } elseif ($name -in $files -or $name -eq 'AirDesk-Skill.exe') {
                    $source = $entry.Open()
                    try { $expected[$name] = (Get-FileHash -InputStream $source -Algorithm SHA256).Hash }
                    finally { $source.Dispose() }
                }
            }
        } finally { $zip.Dispose() }
    } finally { $stream.Dispose() }

    $disabled = $skill.Invoke($null, @($withoutWake, $exe, $false))
    if ($null -ne $disabled) { throw 'Opt-out returned a Wake payload' }
    $register.Invoke($null, @($localData, $startup, $disabled))
    if ((Test-Path -LiteralPath $programs) -or (Test-Path -LiteralPath $startup)) {
        throw 'Opt-out registered Wake'
    }
    foreach ($name in $files) { Assert-Digest (Join-Path $withoutWake $name) $expected[$name] }
    Write-Output 'PASS service mismatch and skill-only installation'

    $payload = $skill.Invoke($null, @($codex, $exe, $true))
    # The junction target is also inside this test. Delete the junction without recursion.
    $redirect = Join-Path $scratch 'redirect'
    $null = New-Item -ItemType Directory -Path $redirect
    $null = New-Item -ItemType Junction -Path $programs -Target $redirect
    try {
        Assert-Rejected 'redirected Programs' { $register.Invoke($null, @($localData, $startup, $payload)) }
        if ((Get-ChildItem -LiteralPath $redirect -Force) -or (Test-Path -LiteralPath $link)) {
            throw 'Registration wrote through a junction or left a shortcut'
        }
    } finally { [IO.Directory]::Delete($programs) }

    $shell = New-Object -ComObject WScript.Shell
    try {
        foreach ($phase in 'install', 'reinstall') {
            if ($phase -eq 'reinstall') { $payload = $skill.Invoke($null, @($codex, $exe, $true)) }
            $register.Invoke($null, @($localData, $startup, $payload))
            foreach ($name in $files) { Assert-Digest (Join-Path $codex $name) $expected[$name] }
            Assert-Digest $wake $expected['AirDesk-Skill.exe']
            if (@(Get-ChildItem -LiteralPath $startup -Force).Count -ne 1 -or ![IO.File]::Exists($link)) {
                throw "Expected just AirDesk Wake.lnk after $phase"
            }
            $shortcut = $shell.CreateShortcut($link)
            try {
                if ($shortcut.TargetPath -ne $wake -or $shortcut.Arguments -or $shortcut.WindowStyle -ne 1 -or
                    $shortcut.WorkingDirectory -ne [IO.Path]::GetDirectoryName($wake)) {
                    throw "Unexpected Wake shortcut after $phase"
                }
            } finally { $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($shortcut) }
        }
        $original = (Get-FileHash -LiteralPath $link).Hash
        $linkBytes = [IO.File]::ReadAllBytes($link)
        # LinkFlags starts at offset 20. WScript.Shell does not expose RunAsUser (0x2000).
        if ($linkBytes[21] -band 0x20) { throw 'New shortcut requests elevation' }
        $register.Invoke($null, @($localData, $startup, $null))
        Assert-Digest $link $original
        Assert-Digest $wake $expected['AirDesk-Skill.exe']
        Write-Output 'PASS junction protection, install, reinstall and opt-out with existing registration'

        foreach ($case in 'extra arguments', 'different target') {
            [IO.File]::WriteAllBytes($link, $linkBytes)
            $shortcut = $shell.CreateShortcut($link)
            try {
                if ($case -eq 'extra arguments') { $shortcut.Arguments = '--unexpected' }
                else { $shortcut.TargetPath = $exe }
                $shortcut.Save()
            } finally { $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($shortcut) }
            $before = (Get-FileHash -LiteralPath $link).Hash
            Assert-Rejected $case { $register.Invoke($null, @($localData, $startup, $payload)) }
            Assert-Digest $link $before
            Assert-Digest $wake $expected['AirDesk-Skill.exe']
        }
    } finally { $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell) }

    $linkBytes[21] = $linkBytes[21] -bor 0x20
    [IO.File]::WriteAllBytes($link, $linkBytes)
    $before = (Get-FileHash -LiteralPath $link).Hash
    Assert-Rejected 'elevated shortcut' { $register.Invoke($null, @($localData, $startup, $payload)) }
    Assert-Digest $link $before
    Assert-Digest $wake $expected['AirDesk-Skill.exe']

    [IO.File]::Delete($link)
    [IO.File]::WriteAllText($wake, 'unrelated app')
    $before = (Get-FileHash -LiteralPath $wake).Hash
    Assert-Rejected 'a foreign executable' { $register.Invoke($null, @($localData, $startup, $payload)) }
    Assert-Digest $wake $before
    if (Test-Path -LiteralPath $link) { throw 'Registered a foreign executable' }
    $custom = Join-Path $codex 'skills\air-desk\SKILL.md'
    [IO.File]::WriteAllText($custom, 'manual changes')
    $before = (Get-FileHash -LiteralPath $custom).Hash
    Assert-Rejected 'manual skill changes' { $skill.Invoke($null, @($codex, $exe, $true)) }
    Assert-Digest $custom $before
    Write-Output 'PASS preserved custom shortcuts, executable and skill'
} finally {
    $resolved = (Resolve-Path -LiteralPath $scratch).ProviderPath
    if ($resolved -ne $scratch -or !$resolved.StartsWith($temp, [StringComparison]::OrdinalIgnoreCase)) {
        throw "Refusing cleanup of redirected scratch path $scratch"
    }
    Remove-TestTree $resolved
}
