#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding()]
param()

. "$PSScriptRoot\Initialize-Node.ps1" -LoadHelpers

$entry = Get-AirDeskService
$rule = Get-AirDeskFirewallRule
if ($rule) { $rule | Remove-NetFirewallRule }
if ($entry) {
    $service = Get-Service -Name AirDesk
    try {
        if ($service.Status -ne 'Stopped') {
            Stop-Service -Name AirDesk
            $service.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
        }
    } finally { $service.Dispose() }
    $deleted = Invoke-CimMethod -InputObject $entry -MethodName Delete
    if ($deleted.ReturnValue -ne 0 -and $deleted.ReturnValue -ne 16) {
        throw "SCM Delete failed with code $($deleted.ReturnValue)."
    }
    if (Get-AirDeskService) { Write-Warning 'Service deletion is pending. Close open service handles before reinstalling.' }
}
Write-Host "AirDesk service and dedicated $airDeskRuleName firewall rule removed or absent."
Write-Host "The program, pairing files, keys, configuration and runtime files were retained in $airDeskBin and $airDeskData."
