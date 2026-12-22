#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [ValidateNotNullOrEmpty()][string]$PeerKey,
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$Fingerprint,
    [ValidateNotNullOrEmpty()][string]$LocalIp,
    [ValidateRange(1024,65535)][int]$Port,
    [ValidateNotNullOrEmpty()][string]$AdvertiseIp,
    [ValidateRange(1024,65535)][int]$AdvertisePort,
    [ValidateSet('auto','dial','listen')][string]$Role,
    [string]$OperatorSid,
    [switch]$ShareWan,
    [string]$ExePath,
    [string]$ExportPath
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if ($Fingerprint -and -not $PeerKey) { throw 'Supply -PeerKey together with -Fingerprint.' }

# Forward only explicit settings so a second invocation reuses the existing identity.
$init = @{}
foreach ($name in @('LocalIp','Port','AdvertiseIp','AdvertisePort','Role',
        'OperatorSid','ShareWan','ExePath','ExportPath')) {
    if ($PSBoundParameters.ContainsKey($name)) { $init[$name] = $PSBoundParameters[$name] }
}
& "$PSScriptRoot\Initialize-Node.ps1" @init
if ($PeerKey) {
    $pair = @{ PeerKey = $PeerKey }
    if ($Fingerprint) { $pair['Fingerprint'] = $Fingerprint }
    & "$PSScriptRoot\Install-Service.ps1" @pair
} else {
    Write-Host 'Run Setup.ps1 on both PCs. Exchange only the .pcpeer files over a trusted channel.'
    Write-Host 'Run Setup.ps1 -PeerKey <other-pc.pcpeer> on each PC. Optionally add -Fingerprint <other-pc-sha256>.'
}
