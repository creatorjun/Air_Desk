#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PeerKey,
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$Fingerprint
)

. "$PSScriptRoot\Initialize-Node.ps1" -LoadHelpers

$node = Get-PcConfiguration
$entry = Get-PcService
$rule = Get-PcFirewallRule
$import = Assert-PcPath $PeerKey
if ([IO.Path]::GetExtension($import) -ine '.pcpeer') { throw 'Select the other PC public .pcpeer file.' }
$paired = Assert-PcPath (Join-Path $pcData 'peer.der') -AllowMissingLeaf
$alreadyPaired = Test-Path -LiteralPath $paired
if ($alreadyPaired) { Assert-PcAcl $paired Secret $node.operator_sid }
if ($entry -and $entry.StartMode -ne 'Auto') {
    throw 'Existing PCControl service has a different start mode. Inspect it before reinstalling.'
}

# The CLI handles the public file, checks any supplied pin and chooses the connection direction.
$arguments = @('--dir', $pcData, 'pair', '--key', $import)
if ($Fingerprint) { $arguments += @('--fingerprint', $Fingerprint) }
elseif (-not $alreadyPaired) { Write-Warning 'No independent fingerprint supplied. Pairing trusts the selected public file.' }
& $pcExe @arguments
if ($LASTEXITCODE -ne 0) { throw 'Pairing failed. Confirm the remote public key and fingerprint.' }
if (-not $alreadyPaired) { Protect-PcNewFile $paired Secret $node.operator_sid }
$node = Get-PcConfiguration
if ($null -eq $node.peer_ip -or $node.dial -isnot [bool]) { throw 'Pairing did not complete.' }
$peerPin = (Get-FileHash -LiteralPath $paired -Algorithm SHA256).Hash.ToLowerInvariant()
if ($Fingerprint -and $peerPin -ne $Fingerprint) {
    throw 'Unexpected stored peer certificate.'
}
Write-Host "Paired peer SHA-256 fingerprint: $peerPin"

if (-not $entry) {
    # Pass the exact quoted image path to SCM without native-command quote conversion in PS 5.1.
    $settings = @{
        Name = 'PCControl'
        DisplayName = 'PC Control'
        PathName = $pcCommand
        ServiceType = [byte]16
        ErrorControl = [byte]1
        StartMode = 'Automatic'
        DesktopInteract = $false
        StartName = 'NT AUTHORITY\LocalService'
    }
    $created = Invoke-CimMethod -ClassName Win32_Service -MethodName Create -Arguments $settings
    if ($created.ReturnValue -ne 0) { throw "SCM Create failed with code $($created.ReturnValue)." }
    $entry = Get-PcService
    if (-not $entry) { throw 'SCM did not register PCControl.' }
}

$sc = Join-Path ([Environment]::SystemDirectory) 'sc.exe'
& $sc failure PCControl reset= 86400 actions= restart/5000/restart/15000/restart/60000
if ($LASTEXITCODE -ne 0) { throw 'Failed to configure service recovery.' }
& $sc failureflag PCControl 1
if ($LASTEXITCODE -ne 0) { throw 'Failed to enable recovery on service errors.' }

# Only the automatically selected listener needs an inbound rule.
if ($rule) { $rule | Remove-NetFirewallRule }
if (-not $node.dial) {
    $firewall = @{
        PolicyStore = 'PersistentStore'
        Name = $pcRuleName
        DisplayName = 'PC Control - paired Tailscale peer'
        Group = $pcRuleGroup
        Program = $pcExe
        Direction = 'Inbound'
        Action = 'Allow'
        Enabled = 'True'
        Profile = 'Any'
        Protocol = 'TCP'
        LocalPort = [int]$node.port
        LocalAddress = $node.local_ip
        RemoteAddress = $node.peer_ip
        EdgeTraversalPolicy = 'Block'
    }
    $null = New-NetFirewallRule @firewall
}
try {
    Start-Service -Name PCControl
    $service = Get-Service -Name PCControl
    $service.WaitForStatus('Running', [TimeSpan]::FromSeconds(25))
    Write-Host "PCControl is running as LocalService. Check the connection to $($node.peer_ip) with the status command."
} catch {
    throw "PCControl could not start. Check $pcRun\service-error.txt and the Windows System log. $($_.Exception.Message)"
}
