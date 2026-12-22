#Requires -Version 5.1
[CmdletBinding()]
param()
$ErrorActionPreference='Stop'
$root = Split-Path -Parent $PSScriptRoot
$work = Join-Path $root 'target\files'
$dist = Join-Path $root 'dist'
$null = New-Item -ItemType Directory -Force -Path $work, $dist
$binary = Join-Path $root 'target\release\air-desk.exe'
$skill = Join-Path $root 'skills\air-desk\SKILL.md'
$compiler = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
$manifest = Join-Path $root 'installer\setup.manifest'
$icon = Join-Path $root 'assets\AirDesk.ico'
$hash = (Get-FileHash $binary -Algorithm SHA256).Hash
$constants = Join-Path $work 'Payload.cs'
Set-Content -LiteralPath $constants -Encoding ASCII -Value ('namespace AirDesk.Files { internal static class Payload { public const string Sha256 = "' + $hash + '"; } }')
$source = @('Window.cs','Upgrade.cs','Client.cs','Launch.cs') | ForEach-Object { Join-Path $PSScriptRoot $_ }
$source += Join-Path $root 'windows\AirDeskForm.cs'
$options = @('/nologo','/target:winexe','/platform:x64','/codepage:65001','/optimize+','/warnaserror+',
    "/win32icon:$icon","/resource:$icon,AirDesk.ico",
    '/reference:System.Management.dll,System.ServiceProcess.dll,System.Windows.Forms.dll,System.Drawing.dll,System.Web.Extensions.dll')
$output = Join-Path $dist 'AirDesk-Files.exe'
& $compiler @options "/win32manifest:$manifest" "/resource:$binary,AirDesk.Binary" "/resource:$skill,AirDesk.Skill" "/out:$output" $constants @source
if ($LASTEXITCODE) { throw 'AirDesk Files build failed' }
Get-FileHash -LiteralPath $binary,$output -Algorithm SHA256
