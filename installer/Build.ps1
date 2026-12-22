#Requires -Version 5.1
[CmdletBinding()]
param([ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version = '0.3.0')

$ErrorActionPreference = 'Stop'
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).ProviderPath
$archive = Join-Path $root "dist\AirDesk-$Version-windows-x64.zip"
$output = Join-Path $root "dist\AirDesk-Setup-$Version.exe"
$compiler = Join-Path ([Environment]::GetFolderPath('Windows')) 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
if (-not (Test-Path -LiteralPath $compiler -PathType Leaf)) { throw 'The x64 .NET Framework compiler is required.' }
if (-not (Test-Path -LiteralPath $archive -PathType Leaf)) { throw 'Run scripts\Package.ps1 before building the installer.' }
if (Test-Path -LiteralPath $output) { throw "Installer already exists: $output" }

$manifest = Join-Path $PSScriptRoot 'setup.manifest'
$source = Join-Path $PSScriptRoot 'AirDeskSetup.cs'
$icon = Join-Path $root 'assets\AirDesk.ico'
$options = @('/nologo', '/target:winexe', '/platform:x64', '/optimize+', '/codepage:65001', '/warnaserror+',
    "/win32icon:$icon", "/resource:$icon,AirDesk.ico",
    '/reference:System.Windows.Forms.dll,System.Drawing.dll,System.ServiceProcess.dll',
    '/reference:System.IO.Compression.dll,System.Runtime.Serialization.dll,Microsoft.CSharp.dll',
    "/win32manifest:$manifest", "/resource:$archive,AirDesk.Payload", "/out:$output", $source,
    (Join-Path $PSScriptRoot 'WakeStartup.cs'), (Join-Path $root 'windows\AirDeskForm.cs'))
& $compiler @options
if ($LASTEXITCODE -ne 0) { throw "Setup compilation failed ($LASTEXITCODE)." }
Get-FileHash -LiteralPath $output -Algorithm SHA256
