#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding(DefaultParameterSetName = 'Node')]
param(
    [Parameter(ParameterSetName = 'Node')][ValidateNotNullOrEmpty()][string]$LocalIp,
    [Parameter(ParameterSetName = 'Node')][ValidateRange(1024,65535)][int]$Port = 47832,
    [Parameter(ParameterSetName = 'Node')][ValidateNotNullOrEmpty()][string]$AdvertiseIp,
    [Parameter(ParameterSetName = 'Node')][ValidateRange(1024,65535)][int]$AdvertisePort,
    [Parameter(ParameterSetName = 'Node')][ValidateSet('auto','dial','listen')][string]$Role = 'auto',
    [Parameter(ParameterSetName = 'Node')][string]$OperatorSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value,
    [Parameter(ParameterSetName = 'Node')][switch]$ShareWan,
    [Parameter(ParameterSetName = 'Node')][string]$ExePath,
    [Parameter(ParameterSetName = 'Node')][string]$ExportPath,
    [Parameter(Mandatory, ParameterSetName = 'Helpers')][switch]$LoadHelpers
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not [Environment]::Is64BitProcess) { throw 'Use 64-bit PowerShell.' }
$airDeskBin = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'AirDesk'
$airDeskData = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) 'AirDesk'
$airDeskExe = Join-Path $airDeskBin 'air-desk.exe'
$airDeskRun = Join-Path $airDeskData 'run'
$airDeskCommand = '"{0}" --dir "{1}" service' -f $airDeskExe, $airDeskData
$airDeskRuleName = 'AirDesk-Peer-TCP'
$airDeskRuleGroup = 'AirDesk'

# The installer and uninstaller dot-source these helpers. No setup runs on import.
function Assert-AirDeskPath([string]$Path, [switch]$AllowMissingLeaf) {
    $candidate = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    if ($candidate -notmatch '^[A-Za-z]:\\' -or $candidate.Substring(2).Contains(':')) {
        throw "Expected a local filesystem path: $Path"
    }
    $cursor = $candidate
    while ($cursor) {
        if ($cursor -ne $candidate -or -not $AllowMissingLeaf -or (Test-Path -LiteralPath $cursor)) {
            if ([IO.File]::GetAttributes($cursor) -band [IO.FileAttributes]::ReparsePoint) {
                throw "Refusing reparse point: $cursor"
            }
        }
        $cursor = [IO.Path]::GetDirectoryName($cursor)
    }
    return $candidate
}

function Assert-AirDeskOperator([string]$Sid) {
    if ($Sid -notmatch '^S-1-5-21-(\d+-){3}\d+$' -or
        [Security.Principal.SecurityIdentifier]::new($Sid).Value -cne $Sid) {
        throw 'Expected a Windows local or domain user SID (S-1-5-21-...).'
    }
}

function Test-AirDeskAddress([string]$Address) {
    $ip = $null
    if (-not [Net.IPAddress]::TryParse($Address, [ref]$ip)) { return $false }
    $bytes = $ip.GetAddressBytes()
    return ($Address -ceq $ip.ToString() -and $bytes.Length -eq 4 -and
        $bytes[0] -notin @(0,127) -and $bytes[0] -lt 224 -and
        -not ($bytes[0] -eq 169 -and $bytes[1] -eq 254))
}

function Assert-AirDeskAddress([string]$Address) {
    if (-not (Test-AirDeskAddress $Address)) {
        throw "Expected a unicast LAN, VPN or public IPv4 address: $Address"
    }
}

function Get-AirDeskLocalIp([string]$Requested) {
    $active = @(Get-NetIPInterface -AddressFamily IPv4 -PolicyStore ActiveStore |
        Where-Object { $_.ConnectionState -eq 'Connected' } |
        Select-Object -ExpandProperty InterfaceIndex)
    $addresses = @(Get-NetIPAddress -AddressFamily IPv4 -PolicyStore ActiveStore |
        Where-Object { $_.InterfaceIndex -in $active -and $_.AddressState -eq 'Preferred' -and
            (Test-AirDeskAddress $_.IPAddress) })
    if ($Requested) {
        Assert-AirDeskAddress $Requested
        if (-not ($addresses | Where-Object { $_.IPAddress -eq $Requested })) {
            throw "LocalIp must be assigned to a connected local interface: $Requested"
        }
        return $Requested
    }

    # A split-tunnel VPN may have no default route. Select it explicitly with -LocalIp.
    $routes = @(Get-NetRoute -AddressFamily IPv4 -PolicyStore ActiveStore |
        Where-Object { $_.DestinationPrefix -eq '0.0.0.0/0' -and $_.State -eq 'Alive' -and
            $_.InterfaceIndex -in $active } |
        Select-Object InterfaceIndex, @{Name='Cost'; Expression={
            [long]$_.RouteMetric + [long]$_.InterfaceMetric
        }} | Sort-Object Cost)
    if ($routes.Count -eq 0 -or ($routes.Count -gt 1 -and $routes[0].Cost -eq $routes[1].Cost)) {
        throw 'No unique preferred IPv4 default route. Supply -LocalIp explicitly.'
    }
    $chosen = @($addresses | Where-Object {
        $_.InterfaceIndex -eq $routes[0].InterfaceIndex -and -not $_.SkipAsSource
    })
    if ($chosen.Count -ne 1) {
        throw 'The default interface needs one preferred IPv4 address. Supply -LocalIp explicitly.'
    }
    return $chosen[0].IPAddress
}

function New-AirDeskAcl([string]$Kind, [string]$Sid) {
    Assert-AirDeskOperator $Sid
    $directory = $Kind -in @('Bin','Data','Run')
    $inherit = if ($directory) { 'OICI' } else { '' }
    $rights = if ($Kind -eq 'Run') { '0x1301bf' } else { '0x1200a9' }
    $sddl = "O:BAD:P(A;$inherit;FA;;;SY)(A;$inherit;FA;;;BA)(A;$inherit;$rights;;;LS)"
    switch ($Kind) {
        'Bin'    { $sddl += "(A;OICI;0x1200a9;;;$Sid)" }
        'Exe'    { $sddl += "(A;;0x1200a9;;;$Sid)" }
        'Data'   { $sddl += "(A;;0x20;;;$Sid)" }       # Traverse this directory only.
        'Config' { $sddl += "(A;;0x120089;;;$Sid)" }   # Read config.json only.
        'Run'    { }                                    # LocalService: Modify.
        'Secret' { }
        default  { throw "Unknown ACL type: $Kind" }
    }
    $acl = if ($directory) {
        [Security.AccessControl.DirectorySecurity]::new()
    } else {
        [Security.AccessControl.FileSecurity]::new()
    }
    $acl.SetSecurityDescriptorSddlForm($sddl)
    return $acl
}

function Assert-AirDeskAcl([string]$Path, [string]$Kind, [string]$Sid) {
    $null = Assert-AirDeskPath $Path
    $expected = New-AirDeskAcl $Kind $Sid
    $actual = Get-Acl -LiteralPath $Path
    $parts = [Security.AccessControl.AccessControlSections]'Owner,Access'
    $actualSddl = $actual.GetSecurityDescriptorSddlForm($parts).Replace('D:PAI','D:P')
    if ($actual.GetType() -ne $expected.GetType() -or
        $actualSddl -cne $expected.GetSecurityDescriptorSddlForm($parts)) {
        throw "Unexpected owner or permissions. Inspect this path before retrying: $Path"
    }
}

function Initialize-AirDeskDirectory([string]$Path, [string]$Kind, [string]$Sid) {
    $null = Assert-AirDeskPath $Path -AllowMissingLeaf
    if (-not (Test-Path -LiteralPath $Path)) {
        # Supply the protected DACL at creation, including under user-writable ProgramData.
        $acl = New-AirDeskAcl $Kind $Sid
        if ($PSVersionTable.PSEdition -eq 'Desktop') {
            $null = [IO.Directory]::CreateDirectory($Path, $acl)
        } else {
            [IO.FileSystemAclExtensions]::Create([IO.DirectoryInfo]::new($Path), $acl)
        }
    }
    Assert-AirDeskAcl $Path $Kind $Sid
}

function Protect-AirDeskNewFile([string]$Path, [string]$Kind, [string]$Sid) {
    $null = Assert-AirDeskPath $Path
    Set-Acl -LiteralPath $Path -AclObject (New-AirDeskAcl $Kind $Sid)
    Assert-AirDeskAcl $Path $Kind $Sid
}

function Get-AirDeskConfiguration {
    $path = Assert-AirDeskPath (Join-Path $airDeskData 'config.json')
    if ((Get-Item -LiteralPath $path).Length -gt 16384) { throw 'Invalid config.json size.' }
    $cfg = Get-Content -LiteralPath $path -Raw -Encoding UTF8 | ConvertFrom-Json
    $sid = $cfg.operator_sid
    Assert-AirDeskOperator $sid
    Assert-AirDeskAcl $airDeskData Data $sid
    Assert-AirDeskAcl $airDeskBin Bin $sid
    Assert-AirDeskAcl $airDeskExe Exe $sid
    Assert-AirDeskAcl $airDeskRun Run $sid
    Assert-AirDeskAcl $path Config $sid
    foreach ($name in @('device.key','device.der','device.pcpeer')) {
        Assert-AirDeskAcl (Join-Path $airDeskData $name) Secret $sid
    }
    Assert-AirDeskAddress $cfg.local_ip
    Assert-AirDeskAddress $cfg.advertise_ip
    if ($cfg.loopback -or [int]$cfg.port -lt 1024 -or [int]$cfg.port -gt 65535 -or
        [int]$cfg.advertise_port -lt 1024 -or [int]$cfg.advertise_port -gt 65535 -or
        $cfg.role -cnotin @('auto','dial','listen')) {
        throw 'Invalid loopback setting, port or connection role.'
    }
    if ($null -ne $cfg.peer_ip) {
        Assert-AirDeskAddress $cfg.peer_ip
        if ($cfg.local_ip -eq $cfg.peer_ip -or $cfg.advertise_ip -eq $cfg.peer_ip -or
            $cfg.dial -isnot [bool] -or
            $cfg.peer_role -cnotin @('auto','dial','listen') -or
            ($cfg.role -eq 'dial' -and -not $cfg.dial) -or
            ($cfg.role -eq 'listen' -and $cfg.dial) -or
            ($cfg.peer_role -eq 'dial' -and $cfg.dial) -or
            ($cfg.peer_role -eq 'listen' -and -not $cfg.dial) -or
            [int]$cfg.peer_port -lt 1024 -or [int]$cfg.peer_port -gt 65535) {
            throw 'Invalid peer configuration.'
        }
    } elseif ($null -ne $cfg.dial -or $null -ne $cfg.peer_port -or $null -ne $cfg.peer_role) {
        throw 'Incomplete peer configuration.'
    }
    return $cfg
}

function Get-AirDeskService {
    $entry = Get-CimInstance -ClassName Win32_Service -Filter "Name='AirDesk'"
    if ($entry -and ($entry.PathName -ne $airDeskCommand -or $entry.StartName -ne 'NT AUTHORITY\LocalService')) {
        throw 'The existing AirDesk service belongs to a different installation.'
    }
    return $entry
}

function Get-AirDeskFirewallRule {
    $rule = Get-NetFirewallRule -Name $airDeskRuleName -PolicyStore PersistentStore -ErrorAction SilentlyContinue
    if ($rule -and ($rule.Group -ne $airDeskRuleGroup -or
        ($rule | Get-NetFirewallApplicationFilter).Program -ne $airDeskExe)) {
        throw 'The existing firewall rule belongs to a different application.'
    }
    return $rule
}

if ($LoadHelpers) { return }

if (Test-Path -LiteralPath (Join-Path $airDeskData 'config.json')) {
    # A follow-up Setup -PeerKey invocation only needs the other device's public file.
    $existing = Get-AirDeskConfiguration
    if (-not $PSBoundParameters.ContainsKey('OperatorSid')) { $OperatorSid = $existing.operator_sid }
    if (-not $PSBoundParameters.ContainsKey('Port')) { $Port = $existing.port }
    if (-not $PSBoundParameters.ContainsKey('ShareWan')) { $ShareWan = [bool]$existing.share_wan }
    if (-not $PSBoundParameters.ContainsKey('LocalIp')) { $LocalIp = $existing.local_ip }
    if (-not $PSBoundParameters.ContainsKey('AdvertiseIp')) { $AdvertiseIp = $existing.advertise_ip }
    if (-not $PSBoundParameters.ContainsKey('AdvertisePort')) { $AdvertisePort = $existing.advertise_port }
    if (-not $PSBoundParameters.ContainsKey('Role')) { $Role = $existing.role }
}
$LocalIp = Get-AirDeskLocalIp $LocalIp
if (-not $AdvertiseIp) { $AdvertiseIp = $LocalIp }
if (-not $AdvertisePort) { $AdvertisePort = $Port }
$Role = $Role.ToLowerInvariant()
Assert-AirDeskAddress $AdvertiseIp
Assert-AirDeskOperator $OperatorSid
if (-not $ExePath) {
    $ExePath = Join-Path $PSScriptRoot '..\air-desk.exe'
    if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
        $ExePath = Join-Path $PSScriptRoot '..\target\release\air-desk.exe'
    }
}
$source = Assert-AirDeskPath $ExePath
if (-not $ExportPath) { $ExportPath = "AirDesk-$AdvertiseIp.pcpeer" }
$export = Assert-AirDeskPath $ExportPath -AllowMissingLeaf
if ([IO.Path]::GetExtension($export) -ine '.pcpeer') { throw 'Use .pcpeer for the public pairing file.' }
foreach ($folder in @($airDeskBin, $airDeskData)) {
    if ($export.StartsWith("$folder\", [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Export the public certificate outside the installation directories.'
    }
}

Initialize-AirDeskDirectory $airDeskBin Bin $OperatorSid
Initialize-AirDeskDirectory $airDeskData Data $OperatorSid
Initialize-AirDeskDirectory $airDeskRun Run $OperatorSid
$null = Assert-AirDeskPath $airDeskExe -AllowMissingLeaf
if (-not (Test-Path -LiteralPath $airDeskExe)) {
    # Avoid inheriting the source file's potentially writable ACL.
    $inputFile = [IO.File]::OpenRead($source)
    try {
        $outputFile = [IO.File]::Open($airDeskExe, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
        try { $inputFile.CopyTo($outputFile) } finally { $outputFile.Dispose() }
    } finally { $inputFile.Dispose() }
    Protect-AirDeskNewFile $airDeskExe Exe $OperatorSid
}
Assert-AirDeskAcl $airDeskExe Exe $OperatorSid
if ((Get-FileHash -LiteralPath $airDeskExe).Hash -ne (Get-FileHash -LiteralPath $source).Hash) {
    throw 'A different binary is installed. No executable was overwritten.'
}

foreach ($name in @('config.json','device.key','device.der','device.pcpeer','peer.der')) {
    $null = Assert-AirDeskPath (Join-Path $airDeskData $name) -AllowMissingLeaf
}
if (-not (Test-Path -LiteralPath (Join-Path $airDeskData 'config.json'))) {
    $arguments = @('--dir', $airDeskData, 'init', '--local-ip', $LocalIp,
        '--operator-sid', $OperatorSid, '--port', $Port, '--advertise-ip', $AdvertiseIp,
        '--advertise-port', $AdvertisePort, '--role', $Role)
    if ($ShareWan) { $arguments += '--share-wan' }
    & $airDeskExe @arguments
    if ($LASTEXITCODE -ne 0) { throw 'Node initialization failed. Inspect any partial files before retrying.' }
    Protect-AirDeskNewFile (Join-Path $airDeskData 'device.key') Secret $OperatorSid
    Protect-AirDeskNewFile (Join-Path $airDeskData 'device.der') Secret $OperatorSid
    Protect-AirDeskNewFile (Join-Path $airDeskData 'device.pcpeer') Secret $OperatorSid
    Protect-AirDeskNewFile (Join-Path $airDeskData 'config.json') Config $OperatorSid
}
$node = Get-AirDeskConfiguration
if ($node.local_ip -ne $LocalIp -or
    $node.advertise_ip -ne $AdvertiseIp -or $node.advertise_port -ne $AdvertisePort -or
    $node.role -cne $Role -or
    $node.operator_sid -ne $OperatorSid -or $node.port -ne $Port -or $node.share_wan -ne [bool]$ShareWan) {
    throw 'Existing configuration differs. No credentials were replaced.'
}
$certificate = Join-Path $airDeskData 'device.der'
$pin = (Get-FileHash -LiteralPath $certificate -Algorithm SHA256).Hash.ToLowerInvariant()
$publicKey = Join-Path $airDeskData 'device.pcpeer'
if (-not (Test-Path -LiteralPath $export)) {
    $outputFile = [IO.File]::Open($export, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
    try {
        $bytes = [IO.File]::ReadAllBytes($publicKey)
        $outputFile.Write($bytes, 0, $bytes.Length)
    } finally { $outputFile.Dispose() }
}
if ((Get-FileHash -LiteralPath $export).Hash -ne (Get-FileHash -LiteralPath $publicKey).Hash) {
    throw 'A different file exists at ExportPath. Choose a new filename.'
}
Write-Host "Local endpoint ${LocalIp}:$Port. Advertised endpoint ${AdvertiseIp}:$AdvertisePort. Role $Role."
Write-Host "Share this public pairing file only: $export"
Write-Host "Compare this SHA-256 fingerprint over a separate trusted channel: $pin"
