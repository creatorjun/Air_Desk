#Requires -Version 5.1
[CmdletBinding()]
param([switch]$TestsOnly)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$compiler = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$work = Join-Path $root 'target\wake'
$dist = Join-Path $root 'dist'
$null = New-Item -ItemType Directory -Force -Path $work, $dist
$core = @('Protocol.cs','AirDeskClient.cs','Diagnostic.cs','CodexRunner.cs','Monitor.cs') |
    ForEach-Object { Join-Path $PSScriptRoot $_ }
$options = @('/nologo','/platform:x64','/warnaserror+','/codepage:65001','/optimize+',
    '/reference:System.Web.Extensions.dll,System.ServiceProcess.dll,System.Windows.Forms.dll,System.Drawing.dll')
$tests = Join-Path $work 'AirDesk-Wake-Tests.exe'
& $compiler @options /target:exe "/out:$tests" @core (Join-Path $PSScriptRoot 'Tests.cs')
if ($LASTEXITCODE) { throw 'Wake test compilation failed' }
& $tests
if ($LASTEXITCODE) { throw 'Wake tests failed' }
if ($TestsOnly) { return }
$manifest = Join-Path $root 'installer\setup.manifest'
$output = Join-Path $dist 'AirDesk-Wake.exe'
& $compiler @options /target:winexe "/out:$output" "/win32manifest:$manifest" @core `
    (Join-Path $PSScriptRoot 'Program.cs') (Join-Path $PSScriptRoot 'Window.cs')
if ($LASTEXITCODE) { throw 'Wake compilation failed' }
Get-FileHash -LiteralPath $output -Algorithm SHA256
