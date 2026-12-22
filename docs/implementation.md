# 구성과 검증 계획

## 연결과 권한

```text
Windows PC A                                           Windows PC B
  AI + Computer Use                                     AI + Computer Use
        ↕ MCP stdio                                           ↕ MCP stdio
  pc-control.exe mcp                                    pc-control.exe mcp
        ↕ 사용자 SID로 제한한 로컬 파이프                      ↕ 로컬 파이프
  PCControl 서비스  ←──── Tailscale 위 상호 TLS ────→  PCControl 서비스
        ↕                                                     ↕
  로컬 작업 기록                                          로컬 작업 기록

  운영자 터미널    ←──── 필요한 방향의 SSH · SFTP ────→  Windows OpenSSH
```

- **접속 방향**은 두 인증서의 SHA-256 지문을 비교해 자동으로 정합니다. 작은 쪽에서 TCP를 시작하고 상대는 자신의 Tailscale IPv4에서만 수신합니다. 양방향 작업의 권한은 동일합니다. 두 주소가 모두 바뀌어도 Tailscale의 장치 주소가 유지되면 앱 설정은 그대로입니다. [Tailscale 장치 주소](https://tailscale.com/docs/concepts/ip-and-dns-addresses)
- **연결 식별**은 페어링한 주소와 양쪽의 인증서 검증을 함께 사용합니다. Rustls가 TLS 인증서를 검증하고, 실제 제시된 인증서가 등록한 원본과 일치해야 첫 패킷을 교환합니다. `.pcpeer` 파일에 비밀 키는 들어 있지 않습니다. 최초 파일을 신뢰할 수 있어야 합니다.
- **Windows 서비스**는 시작 시 키, 작업 저장소, 단일 실행 잠금과 로컬 파이프를 먼저 준비합니다. Windows가 서비스 실행 중으로 표시해도 상대와 연결을 맺는 중일 수 있습니다. Windows의 [서비스와 사용자 세션 분리](https://learn.microsoft.com/en-us/windows/win32/services/interactive-services)에 따라 서비스에서 직접 마우스·키보드·브라우저를 제어하지 않습니다.
- **사용자 도구**는 로컬 전용 파이프에 연결합니다. 일반 모드의 CLI는 서비스 관리자가 보고한 프로세스 ID와 파이프 서버 ID를 대조합니다. MCP는 정해진 필드만 받고 `approve`를 노출하지 않습니다. 동일한 Windows 계정의 다른 프로세스가 실행할 수 있는 CLI와 로컬 파이프는 사람만의 인증 수단이 아닙니다.
- **파일과 셸**은 Windows OpenSSH가 허용하는 계정 범위에서 동작합니다. 작업 API와 SSH 셸은 독립적입니다. SSH 권한을 받은 계정은 작업 API의 제한을 받지 않으므로 해당 계정의 파일 권한과 키를 별도로 관리해야 합니다.

## 장애 시 동작

| 상황 | 처리 |
|---|---|
| Wi-Fi 변경, IP 추가·제거 | [Windows IP Helper 알림](https://learn.microsoft.com/en-us/windows/win32/api/netioapi/nf-netioapi-notifyunicastipaddresschange) 후 250ms를 기다렸다가 주소 표를 다시 읽습니다. 15초 주기로 누락도 보완합니다. 정상 연결은 유지합니다. |
| 공유기 외부 주소만 변경 | `-ShareWan`을 켜면 약 60초마다 `netcheck`를 실행합니다. 측정 실패나 JSON 형식 변경 시 빈 목록이 될 수 있습니다. 전달받은 공인 IP로 새 연결을 시도하지 않습니다. |
| 직접 UDP 경로가 끊김 | Tailscale이 암호화된 중계를 사용할 수 있습니다. 중계와 직접 경로가 모두 막히면 오프라인 상태가 됩니다. [방화벽과 중계](https://tailscale.com/docs/reference/faq/firewall-ports) |
| 원격 서비스 종료, 절전 | 5초마다 상태를 보내고 20초 동안 수신이 없으면 세션을 다시 만듭니다. 재시도 대기 시간은 1, 2, 4, 8, 10초이고 주소 변경은 대기를 깨울 수 있습니다. 연결·인증 시간은 추가됩니다. |
| 수신 확인 유실 | 송신자는 작업 ID와 미확인 상태를 기록합니다. 수신자는 디스크 기록 후 응답합니다. 동일한 ID를 받아도 수락된 작업을 다시 대기로 돌리지 않습니다. 임시 저장 실패는 재시도하고 고정된 거절 사유는 `delivery_error`에 남깁니다. |
| 취소와 완료가 동시에 발생 | 이미 끝난 결과·거절을 우선합니다. 취소만으로 외부 작업이 되돌아가지는 않습니다. 화면 작업 중 장애가 발생하면 실제 상태부터 확인합니다. |

## 코드 위치

| 파일 | 역할 |
|---|---|
| `src/config.rs`, `src/tls.rs` | 장치 키 생성, 공개 파일 검증, 접속 방향 결정, TLS |
| `src/service.rs`, `src/local.rs` | 서비스 관리자, 중지 처리, 운영자 파이프 |
| `src/wire.rs`, `src/network.rs`, `src/wan.rs` | 양방향 프레임, 재접속, IP 감지와 자원 상태 |
| `src/jobs.rs`, `src/mcp.rs` | 디스크 작업 기록, 수신 확인, 로컬 AI 도구 |
| `src/main.rs`, `skills/pc-control/SKILL.md` | 공통 CLI, 사용자 터미널과 파일 전송, AI 지침 |
| `scripts` | 양쪽 공용 설치 및 서비스 제거 |
| `tests/two_nodes.rs`, `tests/Test-Scm.ps1` | 프로세스 통합 시험, 전용 테스트 호스트의 Windows 서비스 시험 |

## 빌드

Rust 1.100.0 x64 MSVC, Visual Studio C++ Build Tools, Windows SDK, CMake 환경에서 소스 루트로 이동합니다. `.cargo/config.toml`이 Windows C 런타임을 정적 링크합니다. CMake가 PATH에 없으면 Visual Studio의 CMake 도구 경로를 빌드 셸에 추가합니다.

```powershell
cargo fmt --check
cargo clippy --locked --all-targets --release -- -D warnings
cargo test --locked --release
cargo build --locked --release
```

`tests/Test-Scm.ps1`은 기존 PCControl 서비스가 없는 전용 Windows 검증 장치에서만 사용합니다. 관리자 권한으로 일시적 수동 시작 서비스와 루프백 상대 프로세스를 만들고 결과를 확인한 뒤 시험 서비스를 삭제합니다. 시험용 키·파일은 별도 시험 폴더에 있으므로 해당 시험 폴더만 정리합니다.

## 검증 현황과 운영 전 확인 순서

1. **완료**. Windows x64 릴리스 빌드, Clippy 경고 0건, 단위 테스트 22개와 두 프로세스의 통합 테스트 1개 통과. 상호 TLS, 다른 키 거부, 역할 자동 선택, 한글 전송, MCP 초기화·도구 호출, 화면 승인 제한, 재시작 및 중복 처리 포함.
2. **완료**. 별도 Windows 11 Pro 노트북에서 같은 빌드를 LocalService로 등록하고 같은 장치의 다른 프로세스와 루프백으로 검증. 키와 데이터 폴더 접근 제어, 양방향 전송, 오프라인 요청, 재시작 및 서비스 제거 확인.
3. **실제 설치 후 확인**. 두 장치의 Tailscale 인증과 무인 모드, `Setup.ps1` 전체 설치와 전용 방화벽 규칙, 양쪽에서 `status`와 메모 회신, Windows 재시작 후 로그인 전 연결을 확인합니다.
4. **실제 망에서 확인**. 한쪽을 모바일 핫스팟으로 전환하고 양쪽 IP가 동시에 바뀌는 상황도 검증합니다. `tailscale ping`과 `watch`로 직접 경로와 중계 경로를 구분합니다. 복구 목표는 양쪽 Tailscale 통신이 다시 가능해진 시점부터 30초 이내 재연결 95%입니다. 아직 측정하지 않은 목표입니다.
5. **실사용 검증**. 양쪽에서 운영자별 SSH 로그인, SFTP 시험 파일 해시 대조, MCP 등록과 Computer Use로 비민감 브라우저 제목 확인을 진행합니다. 화면 잠금 시 보류, 만료된 과제 재실행 방지, 취소·재전송 시 한 번만 실행되는지도 확인합니다.

후속 개발에서는 승인 주체를 운영자 계정과 별도로 분리하고 장치 교체·키 재발급 및 서명된 설치 관리자를 추가할 수 있습니다. GPU 작업과 빌드 자동화는 별도 실행 계정과 프로그램별 허용 목록, 시간·자원 한도를 둔 방식으로 확장합니다.
