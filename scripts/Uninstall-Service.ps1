#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding()]
param()

. "$PSScriptRoot\Initialize-Node.ps1" -LoadHelpers

$entry = Get-PcService
$rule = Get-PcFirewallRule
if ($rule) { $rule | Remove-NetFirewallRule }
if ($entry) {
    $service = Get-Service -Name PCControl
    try {
        if ($service.Status -ne 'Stopped') {
            Stop-Service -Name PCControl
            $service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
        }
    } finally { $service.Dispose() }
    $deleted = Invoke-CimMethod -InputObject $entry -MethodName Delete
    if ($deleted.ReturnValue -ne 0 -and $deleted.ReturnValue -ne 16) {
        throw "SCM Delete failed with code $($deleted.ReturnValue)."
    }
    if (Get-PcService) { Write-Warning 'Service deletion is pending. Close open service handles before reinstalling.' }
}
Write-Host "PCControl service and dedicated $pcRuleName firewall rule removed or absent."
Write-Host "The program, pairing files, keys, configuration and runtime files were retained in $pcBin and $pcData."
