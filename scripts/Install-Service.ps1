#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$PeerKey,
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$Fingerprint
)

. "$PSScriptRoot\Initialize-Node.ps1" -LoadHelpers

$node = Get-AirDeskConfiguration
$entry = Get-AirDeskService
$rule = Get-AirDeskFirewallRule
$import = Assert-AirDeskPath $PeerKey
if ([IO.Path]::GetExtension($import) -ine '.pcpeer') { throw 'Select the other PC public .pcpeer file.' }
$paired = Assert-AirDeskPath (Join-Path $airDeskData 'peer.der') -AllowMissingLeaf
$alreadyPaired = Test-Path -LiteralPath $paired
if ($alreadyPaired) { Assert-AirDeskAcl $paired Secret $node.operator_sid }
if ($entry -and $entry.StartMode -ne 'Auto') {
    throw 'Existing AirDesk service has a different start mode. Inspect it before reinstalling.'
}

# The CLI handles the public file, checks any supplied pin and chooses the connection direction.
$arguments = @('--dir', $airDeskData, 'pair', '--key', $import)
if ($Fingerprint) { $arguments += @('--fingerprint', $Fingerprint) }
elseif (-not $alreadyPaired) { Write-Warning 'No independent fingerprint supplied. Pairing trusts the selected public file.' }
& $airDeskExe @arguments
if ($LASTEXITCODE -ne 0) { throw 'Pairing failed. Confirm the remote public key and fingerprint.' }
if (-not $alreadyPaired) { Protect-AirDeskNewFile $paired Secret $node.operator_sid }
$node = Get-AirDeskConfiguration
if ($null -eq $node.peer_ip -or $node.dial -isnot [bool]) { throw 'Pairing did not complete.' }
$peerPin = (Get-FileHash -LiteralPath $paired -Algorithm SHA256).Hash.ToLowerInvariant()
if ($Fingerprint -and $peerPin -ne $Fingerprint) {
    throw 'Unexpected stored peer certificate.'
}
Write-Host "Paired peer SHA-256 fingerprint: $peerPin"
if ($node.dial) {
    Write-Host "This PC will connect to $($node.peer_ip):$($node.peer_port)."
} else {
    Write-Host "This PC will listen at $($node.local_ip):$($node.port) for $($node.peer_ip)."
}

if (-not $entry) {
    # Pass the exact quoted image path to SCM without native-command quote conversion in PS 5.1.
    $settings = @{
        Name = 'AirDesk'
        DisplayName = 'AirDesk'
        PathName = $airDeskCommand
        ServiceType = [byte]16
        ErrorControl = [byte]1
        StartMode = 'Automatic'
        DesktopInteract = $false
        StartName = 'NT AUTHORITY\LocalService'
    }
    $created = Invoke-CimMethod -ClassName Win32_Service -MethodName Create -Arguments $settings
    if ($created.ReturnValue -ne 0) { throw "SCM Create failed with code $($created.ReturnValue)." }
    $entry = Get-AirDeskService
    if (-not $entry) { throw 'SCM did not register AirDesk.' }
}

$sc = Join-Path ([Environment]::SystemDirectory) 'sc.exe'
& $sc failure AirDesk reset= 86400 actions= restart/5000/restart/15000/restart/60000
if ($LASTEXITCODE -ne 0) { throw 'Failed to configure service recovery.' }
& $sc failureflag AirDesk 1
if ($LASTEXITCODE -ne 0) { throw 'Failed to enable recovery on service errors.' }

# Only the listener needs an inbound rule. Match the local bind endpoint
# after destination NAT, and the peer's exact observed source address.
if ($rule) { $rule | Remove-NetFirewallRule }
if (-not $node.dial) {
    $firewall = @{
        PolicyStore = 'PersistentStore'
        Name = $airDeskRuleName
        DisplayName = 'AirDesk - paired IPv4 peer'
        Group = $airDeskRuleGroup
        Program = $airDeskExe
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
    Start-Service -Name AirDesk
    $service = Get-Service -Name AirDesk
    $service.WaitForStatus('Running', [TimeSpan]::FromSeconds(25))
    Write-Host "AirDesk is running as LocalService. Check the connection to $($node.peer_ip) with the status command."
} catch {
    throw "AirDesk could not start. Check $airDeskRun\service-error.txt and the Windows System log. $($_.Exception.Message)"
}
