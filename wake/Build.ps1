#Requires -Version 5.1
[CmdletBinding()]
param([switch]$TestsOnly)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$compiler = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$work = Join-Path $root 'target\wake'
$dist = Join-Path $root 'dist'
$null = New-Item -ItemType Directory -Force -Path $work, $dist
$core = @('Protocol.cs','AirDeskClient.cs','Diagnostic.cs','CodexRunner.cs','Monitor.cs',
    'Testbed.cs','Profiles.cs','Fixture.cs','SkillInstall.cs','SavedFile.cs') |
    ForEach-Object { Join-Path $PSScriptRoot $_ }
$core += Join-Path $root 'files\Client.cs'
$options = @('/nologo','/platform:x64','/warnaserror+','/codepage:65001','/optimize+',
    '/reference:System.Web.Extensions.dll,System.ServiceProcess.dll,System.Windows.Forms.dll,System.Drawing.dll')
$tests = Join-Path $work 'AirDesk-Wake-Tests.exe'
$testInputs = @('Tests.cs','ProfileTests.cs','FixtureTests.cs','SavedFileTests.cs') |
    ForEach-Object { Join-Path $PSScriptRoot $_ }
& $compiler @options /target:exe "/out:$tests" @core @testInputs
if ($LASTEXITCODE) { throw 'Wake test compilation failed' }
& $tests
if ($LASTEXITCODE) { throw 'Wake tests failed' }
$manifest = Join-Path $root 'installer\setup.manifest'
$icon = Join-Path $root 'assets\AirDesk.ico'
$options += "/win32icon:$icon"
$cli = if ($TestsOnly) { Join-Path $work 'AirDeskAI-Tests.exe' } else { Join-Path $work 'AirDeskAI.exe' }
& $compiler @options /target:exe "/out:$cli" "/win32manifest:$manifest" @core (Join-Path $PSScriptRoot 'Headless.cs')
if ($LASTEXITCODE) { throw 'CLI compilation failed' }
if ($TestsOnly) { return }
$output = Join-Path $dist 'AirDesk-Skill.exe'
$skill = Join-Path $root 'skills\air-desk\SKILL.md'
$yaml = Join-Path $root 'skills\air-desk\agents\openai.yaml'
$options += @("/resource:$cli,AirDesk.AirDeskAI.exe","/resource:$skill,AirDesk.SKILL.md","/resource:$yaml,AirDesk.openai.yaml",
    "/resource:$icon,AirDesk.ico")
$core += Join-Path $root 'windows\AirDeskForm.cs'
& $compiler @options /target:winexe "/out:$output" "/win32manifest:$manifest" @core `
    (Join-Path $PSScriptRoot 'Program.cs') (Join-Path $PSScriptRoot 'Window.cs')
if ($LASTEXITCODE) { throw 'Wake compilation failed' }
Get-FileHash -LiteralPath $output -Algorithm SHA256
