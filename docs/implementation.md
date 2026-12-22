# AirDesk 0.3.0 설계와 구현 검토

AirDesk는 한 쌍의 Windows PC가 TCP 연결 하나로 작업을 주고받도록 합니다. 각 PC는 자기 작업 기록을 관리하고, 유효 기간 안에 상대가 확인하지 않은 변경을 다시 보냅니다. 한쪽이 오프라인이어도 다른 쪽에서 요청을 등록할 수 있습니다. 화면 작업은 대상 PC의 로그인된 사용자 세션에서 승인 후 수행합니다.

[설치·이전](../README.md) · [AI와 Computer Use](computer-use.md) · [병렬 성능과 재현 방법](performance.md) · [검증 결과와 미검증 범위](validation.md)

## 1. 실행 구조와 책임

```text
PC A                                                   PC B
AI / 스킬 또는 CLI                                      AI / 스킬 또는 CLI
     ↕ MCP stdio 또는 CLI                                    ↕
air-desk.exe                                            air-desk.exe
     ↕ 로컬 명명된 파이프                                   ↕
AirDesk 서비스  ←─────── IPv4 TCP 위의 상호 TLS ────────→  AirDesk 서비스
     ↕ Jobs → Book                                         ↕ Jobs → Book
JsonStore → run\state.json                              JsonStore → run\state.json
```

두 PC에 같은 실행 파일을 배포합니다. `A`는 연결을 시작하고 `B`는 수신합니다. 이 구분은 통신과 작업의 출처를 식별할 때 씁니다. 어느 쪽이든 새 작업을 보내거나 상대가 보낸 작업에 답할 수 있습니다. `ssh`와 `sftp`는 사용자 터미널에서 Windows OpenSSH를 직접 실행하며 별도 개인 키와 검증한 호스트 키를 사용합니다.

`service.rs`는 Windows 서비스 관리자(SCM)와 시작·중지 상태를 교환합니다. `main.rs`의 `run`은 설정과 TLS 자료를 확인하고 작업 파일에 잠금을 건 뒤 기록을 복원하고 첫 파이프를 만듭니다. 여기까지 성공하면 SCM에 실행 중이라고 보고합니다. 상대와 연결됐는지는 `status`의 `link.online`에서 따로 확인합니다. `demo`는 루프백 설정에서만 같은 작업 처리 코드를 실행합니다.

## 2. 클린 아키텍처 검토

변경 전에는 작업 규칙과 파일 저장, 응답 JSON 생성이 한 모듈에 있었고 여러 비동기 경로가 같은 잠금을 잡고 디스크 쓰기를 기다렸습니다. 이번 변경에서는 **상태 전이, 저장 시점, 파일 입출력**을 분리했습니다. 저장 구현은 실행 시점에 조립하며 도메인은 저장 위치나 호출자의 통신 방식을 알 필요가 없습니다.

| 경계 | 구현과 의존 방향 | 검토 결과 |
| --- | --- | --- |
| 도메인 | `jobs.rs`의 `Book`, `Job`, `Entry`, `Command`, `View` | 승인, 취소, 충돌, 유효 기간을 한 곳에서 판단합니다. 전이에 시각을 전달하므로 경계 시점을 기다리지 않고 검사할 수 있습니다. 파일, Windows, Tokio, CLI, JSON 값에 의존하지 않습니다. |
| 응용 계층 | `application.rs`의 `Jobs`, `Update`, `Receipt`, `Store` | 도메인 연산을 순서대로 적용하고 저장 성공 후 응답·변경 알림을 공개합니다. 운영 코드가 구체적인 파일 저장소를 참조하지 않습니다. |
| 저장 어댑터 | `storage.rs`의 `JsonStore` → `application::Store` | 파일 잠금, 읽기 제한, 임시 파일 저장과 교체를 담당합니다. 응용 계층 시험에서 실패를 주입하는 메모리 저장소로 대체할 수 있습니다. |
| 사용자 및 통신 어댑터 | `mcp.rs` → `local.rs`, `wire.rs` → `Jobs`, 공통 `framing.rs` | 사용자 요청과 원격 패킷을 각각 허용된 명령과 상태 갱신으로 변환합니다. 원격 패킷은 로컬 명령을 직접 호출할 수 없습니다. |
| 실행 환경과 조립 | `main.rs`, `service.rs`, `config.rs`, `tls.rs`, `network.rs`, `wan.rs` | CLI, 서비스, 장치 인증, 네트워크 감시를 조립합니다. `Agent`가 작업 조회 결과와 연결 상태를 외부 응답 형식으로 결합합니다. |

도메인 자료형에는 Serde 속성과 UUID 생성 코드가 남아 있고, 같은 모듈에 시스템 시계를 읽는 함수가 있습니다. 응용 계층의 작업 조정은 Tokio 채널을 사용합니다. `local.rs`와 `wire.rs`는 `main.rs`의 구체적인 `Agent`를 공유하며 `config.rs`에는 역할 결정과 파일 조작이 함께 있습니다. 새 저장소는 `Store`를 구현해 `main.rs`에서 주입할 수 있습니다. 도메인 필드의 이름이나 형식을 바꿀 때는 저장 파일과 전송 형식 양쪽의 호환성을 확인해야 합니다.

## 3. 두 장치의 신원과 접속 방향

1. `init`은 각 PC에 개인 키 `device.key`, 자체 서명 인증서 `device.der`, 공개 파일 `device.pcpeer`와 `config.json`을 만듭니다. 공개 파일은 `version`이 2인 JSON으로 `ip`, `port`, `role`, `der`를 담습니다. `der`는 인증서를 16진수로 인코딩한 값입니다. 입력 파일은 최대 33 KiB, 디코딩한 인증서는 최대 16 KiB입니다.
2. `pair`는 파일 형식, 주소, 포트, 인증서, 역할을 확인합니다. `--fingerprint`를 주면 인증서 SHA-256 지문을 대조합니다. 지문은 주소·포트·역할을 포함하지 않으므로 상대 기기의 표시값과 함께 확인합니다. 자기 인증서를 등록할 수 없으며 기존 등록과 다른 정보는 덮어쓰지 않습니다. 상대 인증서는 `peer.der`로 저장합니다.
3. `dial`과 `listen`이 연결 방향을 정합니다. 한쪽만 역할을 지정하면 다른 쪽의 `auto`는 반대 역할을 맡습니다. 모두 `auto`면 고정 길이 지문 문자열이 작은 쪽이 접속을 시작합니다. 같은 역할을 양쪽에 강제하면 페어링에 실패합니다.
4. A는 `local_ip`에서 임시 출발지 포트로 `peer_ip`와 `peer_port`에 연결합니다. B는 `local_ip`와 `port`에 바인딩하고 등록한 `peer_ip`에서 오는 연결만 받습니다. 기본 포트는 TCP 47832입니다. 양쪽 모두 `advertise_ip`와 `advertise_port`를 상대에게 알리며 기본값은 로컬 주소와 포트입니다.
5. Rustls가 양쪽 인증서를 검증합니다. TLS 서버 이름은 `air-desk.local`이고, 교환한 인증서가 정확히 한 장이며 등록한 `peer.der`와 바이트 단위로 일치해야 합니다. 두 장치는 첫 `Hello`에서 전송 규약 버전 1, 서로 반대인 `side`, 등록한 상대의 공지 주소를 확인합니다. 공개 파일 버전과 전송 규약 버전은 별도로 관리합니다.

LAN·공인 IPv4·VPN에서 같은 절차를 사용합니다. NAT를 거치면 A가 알린 주소는 B가 실제로 관측하는 출발지 주소여야 합니다. B의 외부 수신 포트는 내부 수신 포트까지 전달되어야 합니다. 방화벽 규칙은 수신 측의 프로그램, 로컬 주소와 포트, 등록한 상대 주소로 제한합니다. 공유기 자동 설정과 중계 기능은 제공하지 않습니다.

## 4. 요청에서 결과까지

```mermaid
sequenceDiagram
    participant U as 요청자
    participant O as 발신 PC
    participant T as 수신 PC
    participant V as 대상 사용자와 AI
    U->>O: pc_request
    O->>O: pending 저장
    O-->>U: job.id 반환
    O->>T: Job(pending)
    T->>T: 검증 후 저장
    T-->>O: Ack(id, pending)
    V->>T: pc_inbox 또는 pc_wait
    T-->>V: 받은 작업 목록
    V->>T: 해당 ID 수락
    T->>T: accepted 저장
    T->>O: Job(accepted)
    O-->>T: 저장 후 Ack
    V->>T: 실행 결과 확인 후 pc_finish
    T->>T: succeeded 또는 failed 저장
    T->>O: Job(최종 상태와 결과)
    O-->>T: 저장 후 Ack
    U->>O: pc_job(id)
    O-->>U: 현재 상태와 결과
```

위 그림은 각 상태가 개별 전송된 경우입니다. 빠르게 연속으로 변경되면 상대는 중간 상태를 건너뛰고 최신 상태를 받을 수 있습니다. `pc_request`가 ID를 반환하면 발신 PC에 등록된 것입니다. `Ack`는 상대의 프로토콜 처리가 끝났음을 뜻합니다. 실제 작업의 성공 여부는 해당 ID의 `job.status`와 `job.result`에서 확인합니다.

### 권한과 상태 전이

| 주체 | 허용하는 동작 | 상태 변화 |
| --- | --- | --- |
| 발신 PC | 작업 생성, 활성 작업 취소 | 새 작업 → `pending`, `pending` 또는 `accepted` → `cancelled` |
| 대상 PC | 대기 중인 요청 수락·거절 | `pending` → `accepted` 또는 `rejected` |
| 대상 PC | 수락한 작업의 결과 보고 | `accepted` → `succeeded` 또는 `failed` |
| 양쪽의 기록 관리 | 생성 후 24시간이 지난 활성 작업 만료 | `pending` 또는 `accepted` → `expired` |

- `task`와 `note`는 대상 AI가 위임 범위에서 `pc_decide`로 판단합니다. `browser`와 `desktop`은 대상 사용자가 로컬 CLI의 `approve` 또는 `reject`로 결정합니다. `approve`는 대화형 터미널에서 내용을 표시하고 `YES`를 확인합니다. MCP는 이 두 명령을 제공하지 않습니다.
- 서비스는 받은 문장을 실행하거나 화면을 조작하지 않습니다. 대상의 AI가 승인 상태를 다시 확인한 뒤 로그인된 세션에서 Computer Use를 사용합니다. 같은 Windows 계정으로 파이프에 접근하는 다른 프로그램과 사용자를 구분하는 별도 인증 수단은 없습니다.
- 작업 ID는 UUID v4입니다. 같은 ID의 `origin`, `kind`, `instruction`, `created`가 바뀌면 충돌입니다. 생성 시각은 Unix 초 단위이며 현재보다 300초를 초과해 앞선 값을 거부합니다. 본문과 결과는 각각 공백이 아닌 내용을 포함하고 NUL이 없는 UTF-8 최대 4,096바이트입니다. 결과는 성공·실패에만 필요합니다.
- 재전송된 `pending`은 이미 처리한 요청을 다시 열지 않습니다. 취소는 수락보다 우선하고 대상의 성공·실패·거절은 동시에 일어난 취소보다 우선합니다. 수락 후 거절로 바꿀 수 없습니다. 보관 기간 안에는 만료 후 늦게 도착한 최종 결과나 거절, 취소를 반영할 수 있습니다. 외부 앱에서 이미 수행한 동작은 취소로 복원되지 않습니다.

## 5. 병렬 처리와 저장 순서

여러 호출이 입출력을 동시에 진행하면서도 한 PC의 작업 기록은 `Jobs`의 전용 작업자 하나가 변경합니다. 서비스의 Tokio 입출력 작업자 두 개와 별도로 `spawn_blocking`에서 저장을 처리합니다. 큐가 차면 생산자가 빈자리를 기다리며 장시간 수신 대기는 별도 한도로 제한합니다.

| 구간 | 한도와 처리 방식 |
| --- | --- |
| MCP 표준 입출력 | JSON-RPC 입력 한 줄 최대 64 KiB. 프로세스당 동시 호출 16개 중 `pc_wait` 최대 4개. 협상·필드 검증은 입력 순서대로 처리하고 완료된 응답은 요청 ID로 구분합니다. |
| 로컬 파이프 | 서비스당 처리 중인 클라이언트 최대 64개, 수신 대기 최대 16개. 요청 최대 64 KiB, 응답 최대 3 MiB. 클라이언트 제한 시간은 통상 8초, `wait` 28초입니다. |
| 작업 기록 | 대기열 128개 호출, 한 번에 준비된 호출을 최대 64개까지 꺼냅니다. 원격 갱신 여러 개가 한 호출에 들어갈 수 있습니다. |
| 연결별 수신 | 완전히 읽은 작업·확인 패킷을 최대 64개까지 대기시키고 한 번에 최대 64개를 적용합니다. 응답 대기열은 이 처리 결과를 최대 4개 묶음까지 보관합니다. |
| 전송 | 로컬 파이프와 TLS 모두 4바이트 빅 엔디언 길이 뒤에 JSON을 씁니다. TLS 프레임의 본문은 1~65,536바이트입니다. 여러 프레임을 모아 64 KiB 이상이 되면 쓰고 묶음 끝에서 한 번 비웁니다. |

`pc_wait`는 수신함 변경을 구독한 뒤 먼저 목록을 조회합니다. 대기 또는 수락 상태인 수신 작업이 있으면 바로 반환하고 비어 있으면 약 20초까지 기다립니다. 새 대기 작업을 저장한 뒤 구독자에게 알립니다. 여러 대화가 같은 요청을 볼 수 있으므로 하나의 ID는 한 대화에서만 실행합니다. 대기 호출이 한도를 초과하면 해당 호출에 오류를 반환해 다른 작업을 처리할 여유를 남깁니다.

### 저장 실패와 재시작

1. `JsonStore`는 `run\agent.lock`을 보유하는 동안 같은 폴더에서 다른 작업자가 기록을 열지 못하게 합니다. `run\state.json`은 UUID별 `job`, `dirty`, 선택적인 `delivery_error`를 보관하는 평문 JSON입니다. 복원 시 파일 크기 12 MiB와 방향별 96건 제한, 키와 작업 ID의 일치 여부, 작업 형식을 확인합니다.
2. 만료 처리가 없는 읽기 전용 묶음은 기존 기록에서 조회합니다. 변경이 필요하면 `BTreeMap`을 복제하고 바뀌지 않은 항목은 `Arc<Entry>`로 공유합니다. 잘못된 명령은 해당 항목을 바꾸기 전에 거부합니다.
3. 실제 변경이 있는 묶음은 한 번 저장합니다. 같은 디렉터리에 임시 파일을 만들고 64 KiB 버퍼로 전체 기록을 쓴 뒤 `flush`와 `sync_all`을 마치고 파일을 교체합니다. 성공하면 새 상태를 채택하고 송신·수신 대기를 깨운 뒤 결과를 전달합니다.
4. 저장에 실패하면 이전 기록을 유지하고 묶음 전체에 오류를 반환합니다. 임시 상태를 읽은 조회 결과와 원격 수신 확인도 전달하지 않습니다. 재시작하면 마지막 저장본에서 미확인 작업을 다시 전송합니다.

기록 한도는 **완료 항목을 포함해 발신 방향별 96건, 총 192건**입니다. 생성 48시간 뒤 다음 처리 시 삭제합니다. 저장할 때마다 전체 JSON을 다시 쓰므로 부하는 기록 수, 본문 크기와 디스크 지연의 영향을 받습니다. 네트워크 처리와 화면 조작의 속도는 별도로 평가해야 합니다.

## 6. 장애 처리와 진단

| 상황 | 동작과 확인할 항목 |
| --- | --- |
| 새 작업 또는 변경 | `dirty=true`인 기록 중 현재 연결에서 아직 보내지 않은 ID·상태만 즉시 보냅니다. 접속 직후와 5초 간격의 상태 전송 시 모든 미확인 기록을 재시도합니다. |
| 중복 또는 지연 응답 | 중복된 작업과 유효 기간을 지난 활성 요청에는 상태를 되돌리지 않고 확인을 보냅니다. 확인의 ID와 상태가 현재 미확인 기록과 맞을 때만 `dirty`를 해제합니다. |
| 거부 또는 임시 장애 | `Nack`은 `invalid_job`, `invalid_transition`, `identity_conflict`, `unknown_job` 중 하나를 `delivery_error`에 남기고 현재 변경의 재시도를 끝냅니다. 저장 장애나 수신 용량 초과에는 확인을 보류합니다. |
| 통신 장애 | 발신 TCP 접속, 양쪽 TLS 협상, `Hello` 교환의 제한 시간은 각각 6초입니다. 프레임 읽기나 송신 묶음 쓰기에 20초를 초과하면 세션을 종료합니다. 재접속 대기는 1, 2, 4, 8, 10초 순이며 이후 10초로 유지합니다. 로컬 주소 변경은 대기를 깨울 수 있습니다. |
| 주소 변화 | Windows IP Helper 알림 후 250ms 뒤 주소를 다시 읽고 15초마다 누락을 보완합니다. `State`에 인터페이스 주소 최대 256개와 CPU·메모리 상태를 담습니다. 선택적인 `-ShareWan`은 60초 주기로 Tailscale `netcheck`를 최대 20초 실행하고 외부 주소를 최대 2개 공유합니다. 관측값으로 접속 대상을 교체하지 않습니다. |
| 서비스·로컬 호출 장애 | SCM 중지 요청 시 정상 종료에 최대 15초를 할당합니다. 서비스 오류는 `run\service-error.txt`, 연결 오류는 `status`의 `link.error`에서 확인합니다. 로컬 호출이 시간 초과돼도 이미 저장된 작업이 있을 수 있으므로 중복 요청 전에 기존 ID와 수신함을 대조합니다. |

파이프 `\\.\pipe\AirDesk-<instance UUID>`는 원격 접속을 거부합니다. 접근 목록에는 SYSTEM, LocalService와 지정한 운영자 SID를 둡니다. 일반 모드 클라이언트는 SCM의 실행 중 서비스 PID와 파이프 서버 PID를 대조합니다. 루프백 시험에서는 이 대조를 생략합니다. 로컬 관리자와 동일한 서비스 계정을 쓰는 다른 프로그램까지 격리하지는 않습니다.

## 7. 빌드와 산출물

Windows x64에서 Rust 1.100.0 MSVC, rustfmt, Clippy, Visual Studio C++ Build Tools, Windows SDK, CMake를 준비합니다. CMake를 빌드 셸의 `PATH`에 포함합니다. `.cargo/config.toml`이 MSVC C 런타임의 정적 링크를 지정합니다. GUI 설치 프로그램에는 x64 .NET Framework의 `csc.exe`가 필요합니다. 소스 루트의 PowerShell에서 순서대로 실행하고 실패 시 해당 단계를 해결한 후 이어갑니다.

```powershell
cargo fmt --check
cargo clippy --locked --all-targets --release -- -D warnings
cargo test --locked --release
cargo build --locked --release
.\wake\Build.ps1
.\files\Build.ps1
.\scripts\Package.ps1
.\installer\Build.ps1
powershell.exe -NoProfile -STA -ExecutionPolicy RemoteSigned -File .\tests\Test-WakeStartup.ps1
powershell.exe -NoProfile -STA -ExecutionPolicy RemoteSigned -File .\tests\Test-Icons.ps1
```

실행 파일과 창은 [AirDesk.ico](../assets/AirDesk.ico)의 양방향 화살표를 공유합니다. Rust는 `build.rs`와 `assets/AirDesk.rc`를 통해 Windows SDK의 `rc.exe`를 호출합니다. 자동 탐색에 실패하면 환경 변수 `RC`에 컴파일러의 전체 경로를 지정합니다. C# 빌드는 `/win32icon`으로 실행 파일에 아이콘을 넣고, `windows/AirDeskForm.cs`는 같은 ICO의 내장 리소스에서 창 아이콘을 읽습니다.

마지막 두 명령은 64비트 Windows PowerShell에서 실행합니다. [Wake 등록 시험](../tests/Test-WakeStartup.ps1)은 빌드한 설치 도우미에서 기본 선택, 해제, 재설치와 기존 파일 보호를 확인합니다. 임시 폴더 안에서만 바로가기를 만들고 시험이 끝나면 삭제합니다.

[아이콘 검사](../tests/Test-Icons.ps1)는 실행 파일 5개의 아이콘을 원본 크기별로 비교하고, 화면에 표시하지 않은 설치 도우미·설치 창·Files·Wake의 작은 아이콘과 큰 아이콘을 확인합니다. Wake 상단 로고는 100~500%에 해당하는 여섯 크기로 그려 봅니다.

빌드 명령은 서비스를 설치하지 않습니다. 기본 테스트에는 두 개의 루프백 프로세스를 사용하는 `tests/two_nodes.rs`가 있습니다. 별도 실행이 필요한 `tests/parallel.rs`는 [성능 문서](performance.md)를 참고합니다. `tests/Test-Scm.ps1`은 실제 서비스를 등록하므로 격리된 검증 장치에서만 별도로 실행합니다. 실제 실행 환경과 통과 여부는 [검증 기록](validation.md)에 구분했습니다.

| 파일 | 용도 |
| --- | --- |
| `target\release\air-desk.exe` | 서비스, CLI, stdio MCP, 루프백 데모와 내장 스킬을 제공하는 단일 실행 파일 |
| `target\wake\AirDeskAI.exe` | 일반 사용자 권한의 CLI와 수신 대기 모드. 배포 ZIP의 `skills/air-desk/scripts`에 포함됩니다. |
| `dist\AirDesk-Skill.exe` | Wake 1.1.1 창과 현재 Windows 계정용 스킬 설치 프로그램 |
| `dist\AirDesk-Files.exe` | 파일 수신·전송과 기존 0.2.0 서비스 업데이트 도우미 |
| `dist\AirDesk-0.3.0-windows-x64.zip` | 실행 파일, 설치·제거 스크립트, 문서, 스킬과 파일별 SHA-256 목록 |
| `dist\AirDesk-0.3.0-source.zip` | Rust 소스, 고정 의존성, 테스트, 설치 프로그램 원본과 빌드 스크립트 |
| `dist\AirDesk-Setup-0.3.0.exe` | Windows 배포 ZIP을 내장한 x64 설치 프로그램. 필요한 파일의 해시를 확인하고 공통 `Setup.ps1`을 호출합니다. |

패키징과 설치 프로그램 빌드는 기존 출력 파일을 덮어쓰지 않습니다. GUI에서는 계정과 로컬 주소를 선택하고 공개 파일을 교환합니다. 포트 변환, 공지 주소 또는 접속 방향을 지정하려면 [PowerShell 설치 절차](../README.md)를 사용합니다.

설치 도우미의 **2번**은 등록된 Windows 사용자 권한으로 스킬과 CLI를 설치하고 MCP를 등록합니다. [로그인 자동 실행](wake.md#로그인-자동-실행)을 선택하면 검증된 `AirDesk-Skill.exe`를 `%LOCALAPPDATA%\Programs\AirDesk`에 설치하고 현재 사용자의 시작프로그램 폴더에 `AirDesk Wake.lnk`를 등록합니다. Windows가 다음 로그인 때 `AirDesk-Skill.exe`를 인수 없이 실행합니다. 이 단계에서 Wake를 바로 시작하거나 서비스를 변경하지 않습니다.

[바로가기 등록 코드](../installer/WakeStartup.cs)는 기존 실행 파일의 SHA-256과 바로가기의 대상, 작업 폴더, 실행 인수, 창 상태, 관리자 실행 여부를 확인합니다. 일치하는 파일은 재사용합니다. 충돌이 있으면 기존 파일을 보존하고 자동 실행 등록을 중단합니다. 스킬과 MCP는 이미 등록됐을 수 있으므로 오류에 표시된 경로를 확인한 뒤 다시 시도합니다.

## 8. 파일·수신·시험 모듈

[파일 전송](files.md)은 같은 TLS 세션 안에서 양쪽이 지원을 확인한 경우에만 활성화됩니다. 메시지와 파일을 분리하고 24 KiB씩 나누어 전송합니다. 서비스의 전송 상태에는 파일 경로와 실행 명령이 없습니다. 파일을 승인하고 저장하는 일은 일반 사용자 CLI가, 저장한 파일을 열지 결정하는 일은 수신 사용자와 파일 전송 창이 담당합니다. [Codex 수신 도우미](wake.md)는 기존 로컬 MCP를 사용하며 로그인한 사용자의 세션에서 실행됩니다.

| 경계 | 구현과 확인 사항 |
| --- | --- |
| 수신 대기 | `Window.cs`와 `Headless.cs`가 같은 `Monitor.cs`를 사용합니다. 같은 사용자 세션의 수신기는 하나만 동작합니다. `AirDeskClient.cs`가 설치된 서비스의 MCP를 호출합니다. |
| 요청 판정 | `Protocol.cs`가 왕복 진단 형식을, `Testbed.cs`가 시험 종류와 입력을 검사합니다. 재조회와 수락이 끝난 요청만 처리합니다. 모델의 확인 문구는 실행 권한을 부여하지 않습니다. |
| 결과 대조 | `Diagnostic.ValidReverse`는 응답 작업 ID, 원래 요청 ID, 코드, 방향, 성공 상태, 해시가 포함된 결과를 대조합니다. 마지막 두 ID는 조회용이며 최종 판정에는 두 작업의 저장된 응답이 필요합니다. |
| 파일 및 시험 | `Fixture.cs`는 제한된 시험 데이터를 임시 저장하고 검사한 뒤 정리합니다. `SavedFile.cs`는 수신 PC에서 로컬로 요청한 파일만 검증하고 엽니다. `Profiles.cs`는 수신자가 미리 등록한 프로젝트와 고정된 시험 명령만 사용합니다. |
| 배포 | `SkillInstall.cs`는 리소스의 해시와 기존 설치본을 대조합니다. 설치 단계의 파일별 교체와 서비스 업데이트는 별개입니다. 패키징 때 스킬 내장본과 ZIP의 세 파일이 일치해야 합니다. |
