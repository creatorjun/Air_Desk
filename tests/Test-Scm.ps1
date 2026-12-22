#Requires -Version 5.1
#Requires -RunAsAdministrator
# Disposable Windows test host only. Uses 127.0.0.1, no firewall changes.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$ExePath)
$ErrorActionPreference='Stop'
$testBinary = $ExePath
. "$PSScriptRoot\..\scripts\Initialize-Node.ps1" -LoadHelpers
if (Get-Service -Name AirDesk -ErrorAction SilentlyContinue) { throw 'AirDesk already installed' }
$source = Assert-AirDeskPath $testBinary
$root = Join-Path $PSScriptRoot ('scm-' + [guid]::NewGuid().ToString('N'))
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
Initialize-AirDeskDirectory $root Bin $sid
$exe = Join-Path $root 'air-desk.exe'
[IO.File]::Copy($source,$exe,$false)
Protect-AirDeskNewFile $exe Exe $sid
$a = Join-Path $root 'one'
$b = Join-Path $root 'two'
$probeSocket = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback,0)
$probeSocket.Start()
$n = $probeSocket.LocalEndpoint.Port
$probeSocket.Stop()
function Invoke-NodeTest([string]$Dir, [string[]]$Arguments) {
    $reply = & $exe --dir $Dir @Arguments
    if ($LASTEXITCODE -ne 0) { throw "CLI failed: $($Arguments[0])" }
    if ($reply) { ($reply -join [Environment]::NewLine) | ConvertFrom-Json }
}
function Wait-NodeTest([string]$Dir, [bool]$Online) {
    for ($attempt = 0; $attempt -lt 65; $attempt++) {
        $state = Invoke-NodeTest $Dir @('status')
        if ($state.link.online -eq $Online) {return $state}
        Start-Sleep -Milliseconds 250
    }
    throw "timeout waiting for link ($Online): $($state.link.error)"
}
foreach ($dir in @($a,$b)){
    Initialize-AirDeskDirectory $dir Data $sid
    Initialize-AirDeskDirectory (Join-Path $dir 'run') Run $sid
    $pin = & $exe --dir $dir init --loopback --local-ip 127.0.0.1 --operator-sid $sid --port $n
    if ($LASTEXITCODE -ne 0 -or $pin -notmatch '^[a-f0-9]{64}$') { throw 'init failed' }
    foreach ($file in @('device.der','device.pcpeer','device.key')){Protect-AirDeskNewFile (Join-Path $dir $file) Secret $sid}
    Protect-AirDeskNewFile (Join-Path $dir 'config.json') Config $sid
}
foreach ($dir in @($a,$b)){
    $other = if ($dir -eq $a) { $b } else { $a }
    $pin = (Get-FileHash -LiteralPath (Join-Path $other 'device.der')).Hash
    Invoke-NodeTest $dir @('pair','--key',(Join-Path $other 'device.pcpeer'),'--fingerprint',$pin)
    Protect-AirDeskNewFile (Join-Path $dir 'peer.der') Secret $sid
    Assert-AirDeskAcl (Join-Path $dir 'config.json') Config $sid
}
$cmd = '"{0}" --dir "{1}" service' -f $exe, $a
$created = $false
$worker = $null
try {
    $settings = @{Name='AirDesk'; DisplayName='AirDesk (loopback acceptance test)'; PathName=$cmd; ServiceType=[byte]16; ErrorControl=[byte]1; StartMode='Manual'; DesktopInteract=$false; StartName='NT AUTHORITY\LocalService'}
    $r = Invoke-CimMethod -ClassName Win32_Service -MethodName Create -Arguments $settings
    if ($r.ReturnValue -ne 0) {throw "SCM registration failed: $($r.ReturnValue)"}
    $created = $true
    Start-Service -Name AirDesk
    $state = Wait-NodeTest $a $false
    $worker = Start-Process -FilePath $exe -ArgumentList ('--dir "{0}" demo' -f $b) -WindowStyle Hidden -PassThru -RedirectStandardError (Join-Path $root 'demo-error.log')
    $state = Wait-NodeTest $a $true
    $first = Invoke-NodeTest $a @('request','note','test-one')
    $limit = (Get-Date).AddSeconds(12)
    do {
        Start-Sleep -Milliseconds 200
        $inbox = Invoke-NodeTest $b @('inbox')
    } until ($inbox.jobs.Count -or (Get-Date) -gt $limit)
    if ($inbox.jobs.Count -ne 1 -or $first.job.id -ne $inbox.jobs[0].id){throw 'outbound delivery failed'}
    $null = Invoke-NodeTest $b @('reject',$first.job.id)
    Stop-Service -Name AirDesk
    $null = Wait-NodeTest $b $false
    $second = Invoke-NodeTest $b @('request','browser','test-two')
    Start-Service -Name AirDesk
    $null = Wait-NodeTest $b $true
    $limit = (Get-Date).AddSeconds(12)
    do {
        Start-Sleep -Milliseconds 200
        $inbox = Invoke-NodeTest $a @('inbox')
        $result = Invoke-NodeTest $a @('job',$first.job.id)
    } until (($inbox.jobs.Count -and $result.job.status -eq 'rejected') -or (Get-Date) -gt $limit)
    if ($inbox.jobs.Count -ne 1 -or $inbox.jobs[0].id -ne $second.job.id -or $result.job.status -ne 'rejected') {throw 'reverse request or reconnect failed'}
    Write-Output "PASS LocalService, protected ACLs, authenticated duplex requests, SCM stop/start, offline delivery, reply, duplicate check"
} finally {
    if ($worker -and -not $worker.HasExited) { $worker.Kill(); $worker.WaitForExit() }
    if ($created) {
        $svc = Get-CimInstance -ClassName Win32_Service -Filter "Name='AirDesk'"
        if ($svc.PathName -cne $cmd) {throw 'Unexpected service path'}
        if ($svc.State -ne 'Stopped') {Stop-Service -Name AirDesk}
        $result = Invoke-CimMethod -InputObject $svc -MethodName Delete
        if ($result.ReturnValue -ne 0) {throw "SCM cleanup failed: $($result.ReturnValue)"}
        Write-Output 'Removed test service'
    }
}
