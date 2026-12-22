#Requires -Version 5.1
#Requires -RunAsAdministrator
[CmdletBinding(DefaultParameterSetName = 'Node')]
param(
    [Parameter(ParameterSetName = 'Node')][string]$LocalIp,
    [Parameter(ParameterSetName = 'Node')][ValidateRange(1024,65535)][int]$Port = 47832,
    [Parameter(ParameterSetName = 'Node')][string]$OperatorSid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value,
    [Parameter(ParameterSetName = 'Node')][switch]$ShareWan,
    [Parameter(ParameterSetName = 'Node')][string]$ExePath,
    [Parameter(ParameterSetName = 'Node')][string]$ExportPath,
    [Parameter(Mandatory, ParameterSetName = 'Helpers')][switch]$LoadHelpers
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
if (-not [Environment]::Is64BitProcess) { throw 'Use 64-bit PowerShell.' }
$pcBin = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'PCControl'
$pcData = Join-Path ([Environment]::GetFolderPath('CommonApplicationData')) 'PCControl'
$pcExe = Join-Path $pcBin 'pc-control.exe'
$pcRun = Join-Path $pcData 'run'
$pcCommand = '"{0}" --dir "{1}" service' -f $pcExe, $pcData
$pcRuleName = 'PCControl-Peer-TCP'
$pcRuleGroup = 'PCControl'

# The installer and uninstaller dot-source these helpers. No setup runs on import.
function Assert-PcPath([string]$Path, [switch]$AllowMissingLeaf) {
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

function Assert-PcOperator([string]$Sid) {
    if ($Sid -notmatch '^S-1-5-21-(\d+-){3}\d+$' -or
        [Security.Principal.SecurityIdentifier]::new($Sid).Value -cne $Sid) {
        throw 'Expected a Windows local or domain user SID (S-1-5-21-...).'
    }
}

function Assert-PcAddress([string]$Address) {
    $ip = [Net.IPAddress]::Parse($Address)
    $bytes = $ip.GetAddressBytes()
    if ($Address -cne $ip.ToString() -or $bytes.Length -ne 4 -or
        $bytes[0] -ne 100 -or $bytes[1] -lt 64 -or $bytes[1] -gt 127) {
        throw "Expected a Tailscale IPv4 address: $Address"
    }
}

function Get-PcLocalIp {
    $cli = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'Tailscale\tailscale.exe'
    if (-not (Test-Path -LiteralPath $cli -PathType Leaf)) {
        throw 'Install and sign in to Tailscale, or supply its IPv4 address with -LocalIp.'
    }
    $cli = Assert-PcPath $cli
    $addresses = @(& $cli ip -4)
    if ($LASTEXITCODE -ne 0 -or $addresses.Count -ne 1) {
        throw 'Expected a single Tailscale IPv4 address. Check the Tailscale connection.'
    }
    return $addresses[0].Trim()
}

function New-PcAcl([string]$Kind, [string]$Sid) {
    Assert-PcOperator $Sid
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

function Assert-PcAcl([string]$Path, [string]$Kind, [string]$Sid) {
    $null = Assert-PcPath $Path
    $expected = New-PcAcl $Kind $Sid
    $actual = Get-Acl -LiteralPath $Path
    $parts = [Security.AccessControl.AccessControlSections]'Owner,Access'
    $actualSddl = $actual.GetSecurityDescriptorSddlForm($parts).Replace('D:PAI','D:P')
    if ($actual.GetType() -ne $expected.GetType() -or
        $actualSddl -cne $expected.GetSecurityDescriptorSddlForm($parts)) {
        throw "Unexpected owner or permissions. Inspect this path before retrying: $Path"
    }
}

function Initialize-PcDirectory([string]$Path, [string]$Kind, [string]$Sid) {
    $null = Assert-PcPath $Path -AllowMissingLeaf
    if (-not (Test-Path -LiteralPath $Path)) {
        # Supply the protected DACL at creation, including under user-writable ProgramData.
        $acl = New-PcAcl $Kind $Sid
        if ($PSVersionTable.PSEdition -eq 'Desktop') {
            $null = [IO.Directory]::CreateDirectory($Path, $acl)
        } else {
            [IO.FileSystemAclExtensions]::Create([IO.DirectoryInfo]::new($Path), $acl)
        }
    }
    Assert-PcAcl $Path $Kind $Sid
}

function Protect-PcNewFile([string]$Path, [string]$Kind, [string]$Sid) {
    $null = Assert-PcPath $Path
    Set-Acl -LiteralPath $Path -AclObject (New-PcAcl $Kind $Sid)
    Assert-PcAcl $Path $Kind $Sid
}

function Get-PcConfiguration {
    $path = Assert-PcPath (Join-Path $pcData 'config.json')
    if ((Get-Item -LiteralPath $path).Length -gt 16384) { throw 'Invalid config.json size.' }
    $cfg = Get-Content -LiteralPath $path -Raw -Encoding UTF8 | ConvertFrom-Json
    $sid = $cfg.operator_sid
    Assert-PcOperator $sid
    Assert-PcAcl $pcData Data $sid
    Assert-PcAcl $pcBin Bin $sid
    Assert-PcAcl $pcExe Exe $sid
    Assert-PcAcl $pcRun Run $sid
    Assert-PcAcl $path Config $sid
    foreach ($name in @('device.key','device.der','device.pcpeer')) {
        Assert-PcAcl (Join-Path $pcData $name) Secret $sid
    }
    Assert-PcAddress $cfg.local_ip
    if ($cfg.loopback -or [int]$cfg.port -lt 1024 -or [int]$cfg.port -gt 65535) {
        throw 'Invalid loopback setting or port.'
    }
    if ($null -ne $cfg.peer_ip) {
        Assert-PcAddress $cfg.peer_ip
        if ($cfg.local_ip -eq $cfg.peer_ip -or $cfg.dial -isnot [bool] -or
            [int]$cfg.peer_port -lt 1024 -or [int]$cfg.peer_port -gt 65535) {
            throw 'Invalid peer configuration.'
        }
    } elseif ($null -ne $cfg.dial) {
        throw 'Incomplete peer configuration.'
    }
    return $cfg
}

function Get-PcService {
    $entry = Get-CimInstance -ClassName Win32_Service -Filter "Name='PCControl'"
    if ($entry -and ($entry.PathName -ne $pcCommand -or $entry.StartName -ne 'NT AUTHORITY\LocalService')) {
        throw 'The existing PCControl service belongs to a different installation.'
    }
    return $entry
}

function Get-PcFirewallRule {
    $rule = Get-NetFirewallRule -Name $pcRuleName -PolicyStore PersistentStore -ErrorAction SilentlyContinue
    if ($rule -and ($rule.Group -ne $pcRuleGroup -or
        ($rule | Get-NetFirewallApplicationFilter).Program -ne $pcExe)) {
        throw 'The existing firewall rule belongs to a different application.'
    }
    return $rule
}

if ($LoadHelpers) { return }

if (Test-Path -LiteralPath (Join-Path $pcData 'config.json')) {
    # A follow-up Setup -PeerKey invocation only needs the other device's public file.
    $existing = Get-PcConfiguration
    if (-not $PSBoundParameters.ContainsKey('OperatorSid')) { $OperatorSid = $existing.operator_sid }
    if (-not $PSBoundParameters.ContainsKey('Port')) { $Port = $existing.port }
    if (-not $PSBoundParameters.ContainsKey('ShareWan')) { $ShareWan = [bool]$existing.share_wan }
    if (-not $PSBoundParameters.ContainsKey('LocalIp')) { $LocalIp = $existing.local_ip }
}
if (-not $LocalIp) { $LocalIp = Get-PcLocalIp }
Assert-PcAddress $LocalIp
Assert-PcOperator $OperatorSid
if (-not $ExePath) {
    $ExePath = Join-Path $PSScriptRoot '..\pc-control.exe'
    if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
        $ExePath = Join-Path $PSScriptRoot '..\target\release\pc-control.exe'
    }
}
$source = Assert-PcPath $ExePath
if (-not $ExportPath) { $ExportPath = "PCControl-$LocalIp.pcpeer" }
$export = Assert-PcPath $ExportPath -AllowMissingLeaf
if ([IO.Path]::GetExtension($export) -ine '.pcpeer') { throw 'Use .pcpeer for the public pairing file.' }
foreach ($folder in @($pcBin, $pcData)) {
    if ($export.StartsWith("$folder\", [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Export the public certificate outside the installation directories.'
    }
}

Initialize-PcDirectory $pcBin Bin $OperatorSid
Initialize-PcDirectory $pcData Data $OperatorSid
Initialize-PcDirectory $pcRun Run $OperatorSid
$null = Assert-PcPath $pcExe -AllowMissingLeaf
if (-not (Test-Path -LiteralPath $pcExe)) {
    # Avoid inheriting the source file's potentially writable ACL.
    $inputFile = [IO.File]::OpenRead($source)
    try {
        $outputFile = [IO.File]::Open($pcExe, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write)
        try { $inputFile.CopyTo($outputFile) } finally { $outputFile.Dispose() }
    } finally { $inputFile.Dispose() }
    Protect-PcNewFile $pcExe Exe $OperatorSid
}
Assert-PcAcl $pcExe Exe $OperatorSid
if ((Get-FileHash -LiteralPath $pcExe).Hash -ne (Get-FileHash -LiteralPath $source).Hash) {
    throw 'A different binary is installed. No executable was overwritten.'
}

foreach ($name in @('config.json','device.key','device.der','device.pcpeer','peer.der')) {
    $null = Assert-PcPath (Join-Path $pcData $name) -AllowMissingLeaf
}
if (-not (Test-Path -LiteralPath (Join-Path $pcData 'config.json'))) {
    $arguments = @('--dir', $pcData, 'init', '--local-ip', $LocalIp,
        '--operator-sid', $OperatorSid, '--port', $Port)
    if ($ShareWan) { $arguments += '--share-wan' }
    & $pcExe @arguments
    if ($LASTEXITCODE -ne 0) { throw 'Node initialization failed. Inspect any partial files before retrying.' }
    Protect-PcNewFile (Join-Path $pcData 'device.key') Secret $OperatorSid
    Protect-PcNewFile (Join-Path $pcData 'device.der') Secret $OperatorSid
    Protect-PcNewFile (Join-Path $pcData 'device.pcpeer') Secret $OperatorSid
    Protect-PcNewFile (Join-Path $pcData 'config.json') Config $OperatorSid
}
$node = Get-PcConfiguration
if ($node.local_ip -ne $LocalIp -or
    $node.operator_sid -ne $OperatorSid -or $node.port -ne $Port -or $node.share_wan -ne [bool]$ShareWan) {
    throw 'Existing configuration differs. No credentials were replaced.'
}
$certificate = Join-Path $pcData 'device.der'
$pin = (Get-FileHash -LiteralPath $certificate -Algorithm SHA256).Hash.ToLowerInvariant()
$publicKey = Join-Path $pcData 'device.pcpeer'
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
Write-Host "Share this public pairing file only: $export"
Write-Host "Compare this SHA-256 fingerprint over a separate trusted channel: $pin"
