# AirDesk 0.3.0 · Windows 11 x64

AirDesk는 두 Windows PC의 AI가 작업을 주고받도록 연결합니다. 두 PC에 **같은 프로그램**을 설치하고 상대가 내보낸 `.pcpeer` 파일을 등록합니다. 양쪽에서 동시에 요청을 보내고 작업 ID별로 진행 상태와 결과를 확인할 수 있습니다. Windows 서비스가 로그인 전부터 연결을 관리하며 각 PC의 AI는 로그인한 사용자 세션에서 로컬 MCP 도구를 사용합니다.

[원격 테스트베드](docs/testbed.md) · [AI와 화면 작업](docs/computer-use.md) · [구조와 빌드](docs/implementation.md) · [병렬 성능 측정](docs/performance.md) · [검증 결과와 범위](docs/validation.md)

**수신 시 Codex 자동 호출**은 [AirDesk Wake](docs/wake.md)를 사용합니다. 기존 서비스를 재설치하거나 키를 다시 교환할 필요가 없습니다. 두 PC에서 보조 앱을 열면 한쪽의 **양방향 진단** 버튼으로 두 PC의 작업 실행과 결과 회신을 확인할 수 있습니다.

**일반 파일을 주고받을 때** Air Desk 스킬은 양방향 모두 [SFTP](#4-ssh-터미널과-sftp)를 우선합니다. 사용자가 전송 방식을 지정하면 그 지시를 따릅니다. SFTP 설정이 없거나 접속할 수 없으면 사유를 알리고 허용된 경우 [AirDesk Files](docs/files.md)를 사용합니다. 호스트 키가 다르거나 인증이 거부되거나 전송 결과가 불분명하면 중단하고 확인합니다.

**화면 조작 없는 원격 시험**에는 양쪽의 AirDesk 0.3.0과 Wake 1.1.1을 사용합니다. 신규 설치 프로그램의 2번 단계는 해당 계정에 스킬과 CLI를 설치하고 MCP를 등록합니다. 새로 설치할 때는 [Wake 로그인 자동 실행](docs/wake.md#로그인-자동-실행)이 기본으로 선택됩니다.

**기존 0.3.0 사용자**는 서비스를 실행한 채 양쪽에서 진행 중인 작업을 마치고 이전 Wake 또는 `AirDeskAI.exe listen`을 종료하세요. 최신 Windows ZIP 최상위의 `AirDesk-Skill.exe`를 열면 스킬과 CLI가 갱신되고 Wake가 시작됩니다. 로그인 자동 실행도 등록하려면 최신 설치 도우미의 **2번**을 사용하세요. 파일 전송 창은 같은 ZIP의 `AirDesk-Files.exe`를 사용하세요. 소스 빌드에서는 두 파일이 `dist`에 있습니다.

양쪽의 수신 상태를 확인하고 대기 중이 아닌 PC에서만 Wake를 열거나 `AirDeskAI.exe listen`으로 대기를 시작하세요. 그다음 한쪽에서 다음 명령을 실행합니다. `profiles=`가 비어 있으면 등록된 프로젝트 시험은 없습니다. [검사 종류와 사전 준비](docs/testbed.md)를 확인하세요.

```powershell
$ai = Join-Path $HOME '.codex\skills\air-desk\scripts\AirDeskAI.exe'
& $ai check
if ($LASTEXITCODE -ne 0) { throw '페어링과 연결 상태를 확인하세요.' }
& $ai probe
if ($LASTEXITCODE -ne 0) { throw '상대의 수신 도우미를 확인하세요.' }
& $ai roundtrip
```

| 원하는 일 | 준비할 것 |
| --- | --- |
| IP 변경 알림, 연결 상태, CPU 수·메모리 확인, 작업 전달 | 양쪽의 AirDesk 서비스, 서로 교환한 공개 키 파일, 연결 가능한 IPv4 경로 |
| 브라우저·데스크톱 작업 | 작업 대상 PC에서 로그인한 사용자, 실행 중인 AI, Computer Use, 로컬 승인 |
| AirDesk 내장 파일 전송 | 양쪽 서비스 버전 0.3.0 이상과 AirDesk Files 또는 CLI |
| 화면 없이 원격 시험과 결과 검증 | 등록된 테스트 프로필 또는 비민감 시험 데이터, 양쪽의 최신 에이전트 스킬과 수신 도우미 |
| 별도 SSH 터미널 및 SFTP | 대상의 Windows OpenSSH 서버, 별도 SSH 인증키와 확인된 호스트 키 |
| 공유기 외부에서 보이는 IP 변경 알림 | 관측할 PC에서 선택적으로 Tailscale CLI와 `-ShareWan` 사용 |

## 구버전에서 이전하는 경우

PC Control 0.1.0을 사용 중이라면 양쪽을 함께 전환합니다. AirDesk의 TLS 인증서 이름은 `air-desk.local`이고, 공개 파일 형식은 `.pcpeer` 버전 2입니다. 구버전 파일은 사용할 수 없습니다.

1. 양쪽에서 기존 요청을 완료하거나 취소하고 미전송 건수(`unsent`)와 결과를 확인합니다. 기존 키와 기록은 원래 PC에 권한을 제한해 보관합니다. 작업 내역은 자동 이전되지 않습니다.
2. 양쪽에서 **구버전 배포 폴더**의 `.\scripts\Uninstall-Service.ps1`을 관리자 권한으로 실행합니다. 기존 서비스와 방화벽 규칙을 정리해 같은 포트에서 충돌을 방지합니다. AirDesk 설치 스크립트는 구버전 설치를 변경하지 않습니다.
3. 아래 설치 절차로 각 PC에서 키를 새로 만들고 새 공개 파일과 지문을 교환합니다. 구버전의 `ProgramData` 폴더를 새 경로에 복사하지 마세요.
4. 기존 `pc-control` MCP 등록과 스킬을 비활성화한 뒤 [AirDesk 등록 안내](docs/computer-use.md)에 따라 `air-desk`를 등록합니다. 양방향으로 메모를 한 건씩 주고받아 결과를 확인합니다.

## 1. 네트워크 준비

**사설망, 공인 IPv4, VPN 중 연결 가능한 경로를 선택합니다.** Tailscale이나 별도 계정 등록은 필수가 아닙니다. 한 PC가 TCP 연결을 시작하고 상대가 수신합니다. 두 PC는 공개 파일에 등록한 인증서를 상호 검증한 뒤 같은 연결로 양방향 요청과 결과를 전달합니다. 연결을 시작하는 쪽도 작업을 받을 수 있습니다.

| 네트워크 | 설정 방법 |
| --- | --- |
| 같은 LAN 또는 라우팅된 사설망 | 각 PC의 사설 IPv4를 사용합니다. 두 PC 사이에 기본 TCP 47832 또는 직접 지정한 수신 포트로 통신할 수 있어야 합니다. |
| VPN | 각 PC의 VPN 어댑터 IPv4를 `-LocalIp`로 지정합니다. VPN 정책에서 두 주소 사이의 통신을 허용합니다. 로그인 전 연결이 필요하면 그 시점에도 VPN을 사용할 수 있어야 합니다. |
| 공인 IPv4가 어댑터에 직접 할당됨 | 해당 주소를 `-LocalIp`로 지정합니다. 상위 네트워크의 수신 규칙도 상대 주소와 수신 포트로 제한합니다. |
| 공유기 뒤에서 서로 다른 망을 연결 | 수신 PC의 공유기에 TCP 포트 전달이 필요합니다. 양쪽에서 상대에게 보이는 IPv4를 `-AdvertiseIp`로 지정합니다. |

AirDesk는 공유기 설정을 자동 변경하거나 중계 서버를 제공하지 않습니다. 통신사 NAT 등으로 수신 경로를 만들 수 없거나 외부에 보이는 주소가 자주 바뀌면 서로 직접 통신 가능한 VPN 주소를 사용하는 편이 좋습니다. 같은 공유기 안에서는 각 PC의 서로 다른 LAN 주소를 사용합니다.

## 2. 두 PC에서 같은 순서로 설치

같은 네트워크에서 기본 포트와 자동 방향을 사용한다면 양쪽에서 `AirDesk-Setup-0.3.0.exe`를 실행합니다. 설치 도우미의 **1번**을 선택하고 Windows 관리자 동의 후 **공개 파일 저장**에서 각 PC의 계정과 연결할 IPv4를 확인합니다. 두 PC의 공개 파일을 교환한 뒤 **상대 공개 파일 선택 및 확인**에서 상대 화면의 주소와 지문을 대조하고 등록합니다.

설치 창을 닫고 등록한 Windows 계정에서 일반 권한으로 도우미의 **2번**을 선택합니다. **로그인할 때 AirDesk Wake 자동 실행**을 선택하면 이 계정이 다음에 로그인할 때부터 Wake가 열립니다. 선택을 해제하면 기존 자동 실행 설정은 유지됩니다. 바로 요청을 받으려면 [현재 세션에서 Wake를 시작](docs/wake.md)하고 아래 ④에서 연결을 확인합니다. 수동 등록은 [Air Desk 스킬과 MCP](docs/computer-use.md)에 설명했습니다.

사용자 지정 주소·포트나 NAT 설정이 필요하면 `AirDesk-0.3.0-windows-x64.zip`을 각 PC의 일반 로컬 폴더에 풀고 **64비트 관리자 PowerShell**에서 압축을 푼 폴더로 이동합니다. 이 버전은 서명되지 않은 로컬 빌드입니다. 패키지의 `SHA256SUMS.txt`로 전송 중 손상을 확인할 수 있습니다. 소스에서 시작한다면 [빌드 절차](docs/implementation.md)를 먼저 진행합니다.

**① 양쪽에서 각각 공개 파일을 만듭니다.** 아래 예시 중 네트워크에 맞는 명령만 선택합니다. 예시 주소는 실제 장치와 공유기의 주소로 바꿉니다. 관리자 계정과 Codex 실행 계정이 다르면 Codex 계정의 일반 PowerShell에서 `[Security.Principal.WindowsIdentity]::GetCurrent().User.Value`로 SID를 확인한 후 첫 실행에 `-OperatorSid`로 지정합니다.

같은 LAN에서 기본 어댑터를 사용한다면 양쪽에서 다음 명령을 실행합니다.

```powershell
.\scripts\Setup.ps1
```

기본 경로와 다른 어댑터를 사용한다면 다음과 같이 직접 지정합니다. 아래 두 명령은 각 PC에서 한 줄씩 실행합니다.

```powershell
# PC 1
.\scripts\Setup.ps1 -LocalIp 10.20.0.11
# PC 2
.\scripts\Setup.ps1 -LocalIp 10.20.0.12
```

서로 다른 공유기 뒤에 있다면 연결을 받을 쪽과 시작할 쪽을 정합니다. 아래 예시에서는 수신 PC의 공유기가 외부 TCP 51000을 내부 `192.168.10.20`의 TCP 47832로 전달해야 합니다. 외부에서 허용할 출발지 주소는 접속 PC의 공인 IPv4로 제한합니다.

```powershell
# 수신 PC
.\scripts\Setup.ps1 -LocalIp 192.168.10.20 -Port 47832 -AdvertiseIp 203.0.113.10 -AdvertisePort 51000 -Role listen
# 접속 PC
.\scripts\Setup.ps1 -LocalIp 192.168.30.40 -AdvertiseIp 198.51.100.20 -Role dial
```

| 옵션 | 적용 기준 |
| --- | --- |
| `-LocalIp` | 현재 PC의 활성 어댑터에 할당된 IPv4입니다. 생략하면 기본 경로와 인터페이스 메트릭의 합이 가장 작은 경로를 고릅니다. 최저값이 동률이거나 해당 인터페이스에 사용할 주소가 하나로 정해지지 않으면 직접 지정합니다. |
| `-Port` | 로컬 수신 포트입니다. 기본값은 47832이며 두 포트 옵션 모두 1024~65535 범위입니다. |
| `-AdvertiseIp` | 상대가 접속할 주소 또는 상대에게 출발지로 보이는 주소입니다. 기본값은 `-LocalIp`입니다. **접속을 시작하는 쪽도** NAT 뒤에 있으면 수신 PC가 실제로 관측할 출발지 IPv4를 등록해야 합니다. |
| `-AdvertisePort` | 상대가 접속할 수신 포트입니다. 기본값은 `-Port`입니다. NAT가 포트를 변환한다면 공유기 외부 포트를 지정합니다. |
| `-Role` | 양쪽이 기본값 `auto`면 인증서 지문 순서로 방향을 정합니다. `dial`은 접속 시작, `listen`은 수신을 뜻합니다. 한쪽만 지정하면 다른 쪽의 `auto`가 반대 역할을 맡습니다. 두 PC가 모두 `dial` 또는 모두 `listen`이면 등록이 실패합니다. |
| `-ShareWan` | 설치된 Tailscale CLI로 외부 관측 주소를 수집하고 상대에게 공유합니다. 기본값은 꺼짐입니다. 관측값이 등록 주소나 방화벽 설정을 바꾸지는 않습니다. |

루프백, 링크 로컬, 멀티캐스트, 브로드캐스트 주소는 설치에 사용할 수 없습니다. 주소를 확인하려면 `Get-NetIPAddress -AddressFamily IPv4`를 실행합니다.

**② 화면에 표시된 `AirDesk-<상대에게 알릴 IPv4>.pcpeer` 파일만 서로 교환합니다.** 공개 인증서, 상대에게 알릴 IPv4와 포트, 연결 역할이 들어 있습니다. 신뢰할 수 있는 경로로 직접 전달합니다. `device.key`, SSH 개인 키, `ProgramData` 폴더는 전달하지 않습니다.

**③ 각 PC에서 상대 파일로 등록합니다.** 상대 PC의 초기화 화면에서 별도로 확인한 64자리 SHA-256 지문을 입력합니다. 두 번째 실행에서 기본 주소와 옵션은 기존 설정을 재사용합니다.

```powershell
$peer = Read-Host '상대 PC에서 받은 .pcpeer 파일 경로'
$pin = Read-Host '상대 PC의 인증서 SHA-256 지문'
.\scripts\Setup.ps1 -PeerKey $peer -Fingerprint $pin
```

지문은 인증서에만 적용되므로 파일의 주소, 포트, 역할도 상대 PC의 출력과 대조합니다. `-Fingerprint`를 생략하면 선택한 파일을 신뢰합니다. 설치 스크립트는 수신 PC에만 `AirDesk-Peer-TCP` 인바운드 규칙을 만들며 실행 파일, 로컬 IPv4, 로컬 TCP 포트와 상대의 정확한 출발지 IPv4로 허용 범위를 제한합니다.

**④ 일반 사용자 PowerShell에서 연결을 확인합니다.**

```powershell
$pc = Join-Path $env:ProgramFiles 'AirDesk\air-desk.exe'
& $pc status
& $pc watch
```

`link.online`이 `true`이고 `link.peer`에 상대 주소가 보이면 상호 인증과 상태 교환이 끝난 것입니다. `watch`는 상태가 바뀔 때 새 줄을 출력합니다. Ctrl+C로 감시만 끝낼 수 있습니다. `link.online`이 거짓이면 `link.peer`와 `peer_resources`는 마지막 관측값일 수 있습니다. 연결 상태는 AirDesk 전용이며 SSH 인증과 AI 실행 여부는 별도로 확인합니다.

## 3. 양방향으로 작업 보내기

첫 PC에서 다음 명령을 실행합니다.

```powershell
$pc = Join-Path $env:ProgramFiles 'AirDesk\air-desk.exe'
$request = & $pc request note '연결 테스트입니다. 수신 결과만 회신해 주세요.' | ConvertFrom-Json
$request.job.id
```

상대 PC에서 해당 ID와 내용을 확인한 후 수락하거나 `reject`로 거절합니다. 수락할 때는 터미널에서 `YES`를 직접 입력합니다.

```powershell
$pc = Join-Path $env:ProgramFiles 'AirDesk\air-desk.exe'
& $pc inbox
$id = Read-Host '확인한 요청 UUID'
& $pc approve $id
& $pc finish $id '수신 확인'
```

보낸 PC에서 `& $pc job $request.job.id`로 결과를 확인합니다. 두 PC의 순서를 바꿔 같은 방식으로 요청할 수 있습니다. 취소는 발신 측 `cancel`, 실패 보고는 수신 측 `finish <id> <사유> --failed`를 사용합니다. 취소 전에 수행한 동작은 복원되지 않습니다.

### 여러 요청을 동시에 처리할 때

- 독립적인 요청마다 `job.id`를 기록합니다. 요청을 보낸 순서와 결과가 도착하는 순서는 다를 수 있습니다. 같은 파일을 수정하거나 같은 화면에서 입력하는 작업은 앞선 작업의 결과를 확인하고 순서대로 처리합니다.
- `status`의 `unsent`는 아직 상대의 응답을 기다리는 변경 건수입니다. 0이어도 개별 요청이 완료됐다는 뜻은 아닙니다. `job <id>`에서 `delivery_error`, `job.status`, `job.result`를 확인합니다.
- 연결이 끊겼을 때는 기존 ID를 먼저 조회합니다. 요청 생성 중 응답이 유실되어 ID를 받지 못했다면 상대의 수신함과 실제 작업 여부를 대조한 후 재요청을 결정합니다.

[AI 스킬과 Computer Use 연결 안내](docs/computer-use.md)에는 Codex MCP 등록, 받은 화면 작업 승인, 결과 검증 절차가 있습니다. `air-desk.exe skill`은 서비스 빌드 당시의 안내를 출력합니다. 스킬을 별도로 업데이트한 뒤에는 현재 계정의 `$HOME\.codex\skills\air-desk\SKILL.md`가 최신 지침입니다. 서비스는 받은 문장을 자동 실행하거나 로그인 화면을 조작하지 않습니다.

## 4. SSH 터미널과 SFTP

AirDesk의 `ssh`와 `sftp` 명령은 [Windows OpenSSH](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_install_firstuse)를 실행합니다. **AirDesk의 키 파일과 OpenSSH 인증은 별개입니다.** 상대의 등록 IPv4로 SSH에 직접 접속할 수 있어야 하며 AirDesk의 포트 전달 규칙으로는 SSH가 연결되지 않습니다. 두 방향 모두 SSH가 필요하면 양쪽 Windows에 OpenSSH Server와 Client를 구성하고 `sshd` 시작 유형을 자동으로 지정합니다.

1. 작업용 Windows 표준 계정을 준비하고 필요한 작업 폴더에 수정 권한을 부여합니다. 복구용 관리자 계정과 시스템 파일의 소유권은 유지합니다. GPU·빌드 도구는 해당 계정에서 직접 실행되는지 확인합니다.
2. 대상의 [허용 사용자와 공개키 인증 설정](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh-server-configuration)을 확인합니다. 기존 `from=` 제한과 Windows 방화벽 원격 주소가 옛 LAN IP에 고정돼 있으면 인증 또는 접속이 거부됩니다. 허용할 상대의 출발지 IPv4와 대상 포트만 지정합니다. 설치 시 생기는 광범위한 기본 규칙도 점검합니다.
3. SSH 클라이언트 개인 키는 접속을 시작하는 PC에만 두고 [대상 계정에 공개키를 등록](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_keymanagement)합니다. 원격 콘솔에서 직접 확인한 호스트 공개키를 `known_hosts`에 `<상대 등록 IPv4> ssh-ed25519 <호스트 공개키 본문>` 형식으로 등록합니다. 기존에 다른 주소로 등록한 키는 주소가 다르면 자동으로 적용되지 않습니다.
4. 등록된 운영자 계정의 터미널에서 실행합니다. 서비스가 SSH 개인 키를 읽거나 공유하지 않습니다.

```powershell
$pc = Join-Path $env:ProgramFiles 'AirDesk\air-desk.exe'
$account = Read-Host '상대 Windows 로컬 계정'
$key = Read-Host '이 PC의 SSH 개인 키 경로'
$hostsFile = Read-Host '호스트 키를 검증한 known_hosts 경로'
& $pc ssh $account --identity $key --known-hosts $hostsFile
& $pc sftp $account --identity $key --known-hosts $hostsFile
```

별칭을 등록한 경우 각 PC에서 Windows OpenSSH의 `ssh.exe -G <별칭>`으로 접속 정보를 확인한 뒤 `ssh.exe <별칭>` 또는 `sftp.exe <별칭>`을 사용합니다. 위 AirDesk 명령은 페어의 등록 주소와 명시한 계정·키 파일을 사용합니다. [양방향 검증 절차](docs/files.md#양방향-ssh-및-sftp-확인)에 따라 각 PC에서 따로 연결을 시작하세요.

대화형 SSH 연결이 끊긴 후에는 다시 접속해야 합니다. 서비스의 재연결은 작업 전달 채널을 복구합니다. 기존 SSH 셸과 실행 중이던 앱 상태까지 복원하지는 않습니다.

## 운영과 제거

- 장치 주소, CPU 논리 코어 수와 물리 메모리 상태를 페어링된 상대에게 전달합니다. 가상 어댑터나 전역 IPv6 주소가 포함될 수 있습니다. `-ShareWan`은 외부 관측 주소를 추가합니다. [Tailscale netcheck](https://tailscale.com/docs/reference/tailscale-cli#netcheck) 실패 시 외부 주소는 미확인으로 표시합니다.
- 작업 본문과 결과는 각각 UTF-8 4,096바이트까지이며 디스크에 평문으로 저장됩니다. 비밀을 담지 마세요. 작업 유효 시간은 24시간이며 생성 후 48시간 동안 완료 건을 포함해 방향별 최대 96건을 보관합니다. 한도에 도달하면 기존 기록이 보관 기한을 지나 정리될 때까지 새 요청을 받지 못합니다.
- 설치 파일은 `C:\Program Files\AirDesk`, 설정과 키는 `C:\ProgramData\AirDesk`에 있습니다. 서비스 실행 계정은 `LocalService`입니다. 다른 동일 계정 서비스와 로컬 관리자까지 격리하는 설계는 아닙니다. 작업 상태는 `run\state.json`, 서비스 기동 오류는 `run\service-error.txt`를 확인합니다.
- 관리자 PowerShell에서 `Stop-Service AirDesk`로 중지하고 `Start-Service AirDesk`로 재개합니다. `.\scripts\Uninstall-Service.ps1`은 서비스와 전용 방화벽 규칙을 제거합니다. 복구를 위해 프로그램·키·설정·작업 내역은 남깁니다. 별도 OpenSSH와 Tailscale은 그대로 유지됩니다.
- 사용자별 [Wake 자동 실행 설정과 제거](docs/wake.md#로그인-자동-실행)는 서비스 제거와 별도로 진행합니다.
- 등록에 사용한 로컬 IPv4, 상대에게 알린 IPv4·포트, 키가 바뀌면 재등록이 필요합니다. 다른 어댑터의 주소가 바뀌어도 등록한 주소가 유지되면 그대로 사용합니다. 재등록하려면 양쪽에서 미처리 작업을 확인하고 서비스를 제거합니다. 기존 데이터 폴더를 관리자만 접근할 수 있도록 별도 보관한 뒤 두 PC에서 새 공개 파일을 만들어 교환합니다. 같은 이름의 이전 공개 파일이 있으면 새 폴더를 사용하거나 `-ExportPath`로 새 파일 이름을 지정합니다.
- `AirDesk-0.3.0-windows-x64.zip`에는 실행 파일, 설치·제거 스크립트, 스킬, 문서가 들어 있습니다. `AirDesk-0.3.0-source.zip`에는 소스 코드, 빌드 설정, 테스트와 패키징 스크립트가 포함됩니다.
