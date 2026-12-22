# PC Control · Windows 11 x64

두 PC에 **같은 프로그램**을 설치하고 상대가 내보낸 `.pcpeer` 파일 하나씩을 등록합니다. 어느 쪽에서도 작업을 보내고 결과를 받을 수 있습니다. Windows 서비스가 로그인 전부터 연결을 관리하며 AI는 사용자 세션에서 로컬 MCP 도구를 사용합니다.

| 원하는 일 | 준비할 것 |
| --- | --- |
| IP 변경 알림, 연결 상태, CPU 수·메모리 확인, 작업 전달 | 양쪽의 Tailscale과 PC Control 서비스 |
| 브라우저·데스크톱 작업 | 작업 대상 PC에서 로그인한 사용자, 실행 중인 AI, Computer Use, 로컬 승인 |
| 터미널 및 파일 관리 | 대상의 Windows OpenSSH 서버, 별도 SSH 인증키와 확인된 호스트 키 |
| 공유기 외부에서 보이는 IP 변경 알림 | 최초 설정 시 양쪽에서 `-ShareWan` 사용 |

## 1. 네트워크 준비

양쪽 PC에 [Tailscale Windows 클라이언트](https://tailscale.com/download/windows)를 설치하고 같은 사설망에 로그인합니다. 로그인 전에도 연결하려면 양쪽에서 [Run unattended](https://tailscale.com/docs/how-to/run-unattended)를 켭니다. 조직에서 관리하는 장치라면 해당 망에서 허용된 계정과 정책을 사용합니다.

- 두 장치 사이의 TCP 47832를 Tailscale 정책에서 허용합니다. 설치 시 실제 수신하는 쪽에만 해당 실행 파일, 두 장치의 Tailscale 주소와 포트를 지정한 Windows 방화벽 규칙을 만듭니다. 공유기 포트 포워딩은 필요하지 않습니다. [Tailscale 권한 규칙](https://tailscale.com/docs/features/access-control/grants/grants-explained)은 누적되므로 기존 광범위 허용도 점검합니다.
- 직접 통신이 어려우면 Tailscale이 [암호화된 중계 경로](https://tailscale.com/docs/reference/connection-types)를 이용할 수 있습니다. 절전·로그인 만료·인터넷 장애·중계 차단 중에는 통신이 보장되지 않습니다. [장치 키 만료](https://tailscale.com/docs/features/access-control/key-expiry)를 확인하고 전원 연결 중 절전 정책을 사용 목적에 맞게 정합니다.
- 이 프로그램은 Windows 서비스 및 Rust 실행 파일입니다. Docker, Kubernetes, 별도 중계 서버 운영, 기존 테스트베드 도구가 필요하지 않습니다.

## 2. 두 PC에서 같은 순서로 설치

배포 ZIP을 각 PC의 일반 로컬 폴더에 풀고 **64비트 관리자 PowerShell**에서 압축을 푼 폴더로 이동합니다. 이 버전은 서명되지 않은 로컬 빌드입니다. 패키지의 `SHA256SUMS.txt`로 전송 중 손상을 확인할 수 있습니다.

**① 양쪽에서 각각 공개 파일을 만듭니다.** 로컬 인터페이스와 공유기 외부 관측 IP의 변화를 공유하는 예입니다.

```powershell
.\scripts\Setup.ps1 -ShareWan
```

공유기 외부 관측값이 필요 없으면 첫 실행에서 `-ShareWan`을 생략합니다. Tailscale IPv4는 자동으로 찾습니다. 관리자 계정과 Codex 실행 계정이 다르면 Codex 계정의 일반 PowerShell에서 `[Security.Principal.WindowsIdentity]::GetCurrent().User.Value`로 SID를 확인하고, 초기화할 때 `-OperatorSid`에 지정합니다. 로컬 또는 도메인 사용자 SID를 지원합니다.

**② 화면에 표시된 `PCControl-100.…pcpeer` 파일만 서로 교환합니다.** 공개 인증서와 Tailscale IPv4, 포트가 들어 있습니다. 신뢰할 수 있는 경로로 직접 전달합니다. `device.key`, SSH 개인 키, `ProgramData` 폴더는 전달하지 않습니다.

**③ 각 PC에서 상대 파일로 등록합니다.** 두 번째 실행에서 기본 주소와 옵션은 기존 설정을 재사용합니다.

```powershell
$peer = Read-Host '상대 PC에서 받은 .pcpeer 파일 경로'
.\scripts\Setup.ps1 -PeerKey $peer
```

파일의 출처를 독립적으로 확인하려면 위 설치 명령에 `-Fingerprint`를 추가하고 상대 기기의 초기화 화면에서 직접 확인한 64자리 인증서 SHA-256 지문을 전달합니다. 지문은 인증서에만 적용되므로 주소와 포트도 확인합니다. 지문을 생략하면 선택한 파일을 신뢰합니다. 양쪽 프로그램이 인증서 지문 순서로 접속 방향을 정합니다. 서버나 클라이언트 선택은 없습니다.

**④ 일반 사용자 PowerShell에서 연결을 확인합니다.**

```powershell
$pc = Join-Path $env:ProgramFiles 'PCControl\pc-control.exe'
& $pc status
& $pc watch
```

`link.online`이 `true`이고 `link.peer`에 상대 주소가 보이면 상호 인증과 상태 교환이 끝난 것입니다. `watch`는 상태가 바뀔 때 새 줄을 출력합니다. Ctrl+C로 감시만 끝낼 수 있습니다. `link.online`이 거짓이면 `link.peer`와 `peer_resources`는 마지막 관측값일 수 있습니다. 연결 상태는 PC Control 전용이며 SSH 인증과 AI 실행 여부는 별도로 확인합니다.

## 3. 양방향으로 작업 보내기

첫 PC에서 다음 명령을 실행합니다.

```powershell
$pc = Join-Path $env:ProgramFiles 'PCControl\pc-control.exe'
$request = & $pc request note '연결 테스트입니다. 수신 결과만 회신해 주세요.' | ConvertFrom-Json
$request.job.id
```

상대 PC에서 해당 ID와 내용을 확인한 후 수락하거나 `reject`로 거절합니다. 수락할 때는 터미널에서 `YES`를 직접 입력합니다.

```powershell
$pc = Join-Path $env:ProgramFiles 'PCControl\pc-control.exe'
& $pc inbox
$id = Read-Host '확인한 요청 UUID'
& $pc approve $id
& $pc finish $id '수신 확인'
```

보낸 PC에서 `& $pc job $request.job.id`로 결과를 확인합니다. 두 PC의 순서를 바꿔 같은 방식으로 요청할 수 있습니다. 취소는 발신 측 `cancel`, 실패 보고는 수신 측 `finish <id> <사유> --failed`를 사용합니다. 취소 전에 수행한 동작은 복원되지 않습니다.

[AI 스킬과 Computer Use 연결 안내](docs/computer-use.md)에는 Codex MCP 등록, 받은 화면 작업 승인, 결과 검증 절차가 있습니다. `pc-control.exe skill`로 실행 파일에 포함된 지침도 읽을 수 있습니다. 서비스는 받은 문장을 자동 실행하거나 로그인 화면을 조작하지 않습니다.

## 4. SSH 터미널과 SFTP

Windows에서 [Tailscale SSH 서버의 지원 대상](https://tailscale.com/docs/features/tailscale-ssh)을 확인하세요. 이 프로그램은 [Windows OpenSSH](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_install_firstuse)를 Tailscale 위에서 사용합니다. 두 방향 모두 SSH가 필요하면 양쪽 Windows에 OpenSSH Server와 Client를 구성하고 `sshd` 시작 유형을 자동으로 지정합니다. **PC Control의 키 파일과 OpenSSH 인증은 별개입니다.**

1. 작업용 Windows 표준 계정을 준비하고 필요한 작업 폴더에 수정 권한을 부여합니다. 복구용 관리자 계정과 시스템 파일의 소유권은 유지합니다. GPU·빌드 도구는 해당 계정에서 직접 실행되는지 확인합니다.
2. 대상의 [허용 사용자와 공개키 인증 설정](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh-server-configuration)을 확인합니다. 기존 `from=` 제한과 Windows 방화벽 원격 주소가 메인 PC의 옛 LAN IP에 고정돼 있으면 인증 또는 접속이 거부됩니다. 허용할 상대의 Tailscale IP와 대상 포트만 지정합니다. 설치 시 생기는 광범위한 기본 규칙도 점검합니다.
3. SSH 클라이언트 개인 키는 접속을 시작하는 PC에만 두고 [대상 계정에 공개키를 등록](https://learn.microsoft.com/en-us/windows-server/administration/openssh/openssh_keymanagement)합니다. 원격 콘솔에서 직접 확인한 호스트 공개키를 `known_hosts`에 `<상대 Tailscale IP> ssh-ed25519 <호스트 공개키 본문>` 형식으로 등록합니다. 기존에 다른 주소로 등록한 키는 주소가 다르면 자동으로 적용되지 않습니다.
4. 등록된 운영자 계정의 터미널에서 실행합니다. 서비스가 SSH 개인 키를 읽거나 공유하지 않습니다.

```powershell
$pc = Join-Path $env:ProgramFiles 'PCControl\pc-control.exe'
$account = Read-Host '상대 Windows 로컬 계정'
$key = Read-Host '이 PC의 SSH 개인 키 경로'
$hostsFile = Read-Host '호스트 키를 검증한 known_hosts 경로'
& $pc ssh $account --identity $key --known-hosts $hostsFile
& $pc sftp $account --identity $key --known-hosts $hostsFile
```

대화형 SSH 연결이 끊긴 후에는 다시 접속해야 합니다. 서비스의 재연결은 작업 전달 채널을 복구합니다. 기존 SSH 셸과 실행 중이던 앱 상태까지 복원하지는 않습니다.

## 운영과 제거

- 장치 주소, CPU 논리 코어 수와 물리 메모리 상태를 페어링된 상대에게 전달합니다. 가상 어댑터나 전역 IPv6 주소가 포함될 수 있습니다. `-ShareWan`은 외부 관측 주소를 추가합니다. [Tailscale netcheck](https://tailscale.com/docs/reference/tailscale-cli#netcheck) 실패 시 외부 주소는 미확인으로 표시합니다.
- 작업 본문과 결과는 각각 UTF-8 4,096바이트까지이며 디스크에 평문으로 저장됩니다. 비밀을 담지 마세요. 한 방향당 96건, 유효 시간은 24시간, 최종 상태 보관은 생성 후 48시간입니다. 기한이 지난 항목은 다음 동기화나 조회 때 정리합니다.
- 설치 파일은 `C:\Program Files\PCControl`, 설정과 키는 `C:\ProgramData\PCControl`에 있습니다. 서비스 실행 계정은 `LocalService`입니다. 다른 동일 계정 서비스와 로컬 관리자까지 격리하는 설계는 아닙니다. 작업 상태는 `run\state.json`, 서비스 기동 오류는 `run\service-error.txt`를 확인합니다.
- 관리자 PowerShell에서 `Stop-Service PCControl`로 중지하고 `Start-Service PCControl`로 재개합니다. `.\scripts\Uninstall-Service.ps1`은 서비스와 전용 방화벽 규칙을 제거합니다. 복구를 위해 프로그램·키·설정·작업 내역은 남깁니다. 별도 OpenSSH와 Tailscale은 그대로 유지됩니다.
- 일반 DHCP 변경에는 재설정이 필요하지 않습니다. 장치 삭제·재등록으로 **Tailscale 주소 자체**가 바뀌거나 키가 교체되면 재등록이 필요합니다. 기존 페어링이 다른 파일로 조용히 바뀌지 않습니다. 양쪽 서비스 제거 후 기존 데이터 폴더를 관리자만 접근할 수 있게 별도 보관하고 양쪽에서 다시 초기화합니다.
- [설계와 검증 계획](docs/implementation.md)을 참고하세요. 배포본에는 실행 파일과 스크립트, 스킬, 문서가 포함됩니다.
