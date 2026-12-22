# 화면 조작 없이 원격 PC에서 시험하기

AirDesk 0.3.0이 연결된 두 PC에 **Air Desk 스킬과 Wake 1.1.1**을 설치합니다. `check`는 현재 PC에서 연결 정보를 읽고, `probe`는 상대 PC에 작업을 보내 수신 도우미의 응답을 확인합니다. 원격 시험을 선택할 때는 두 결과를 모두 확인하세요.

## 1. 두 PC에 설치하기

[AirDesk 서비스 설치와 페어링](../README.md)을 마친 뒤 각 PC에서 등록한 Windows 계정으로 로그인합니다. 일반 권한으로 실행한 `AirDesk-Setup-0.3.0.exe`의 **2번**으로 스킬과 CLI를 설치하고 MCP를 등록합니다. [Wake 로그인 자동 실행](wake.md#로그인-자동-실행)을 선택하면 다음 로그인 때 수신 창이 열립니다. 이번 세션에서 바로 사용하려면 [시작과 종료](wake.md#시작과-종료)를 따르세요.

수동 설치 시에는 기존 Wake나 `AirDeskAI.exe listen`이 처리 중인 작업을 확인하고 종료합니다. Windows 배포 ZIP을 푼 폴더의 최상위에 `AirDesk-Skill.exe`가 있습니다. 소스에서 빌드한 경우 `dist`에 있습니다.

- **창에서 설치**하려면 배포 파일의 출처와 SHA-256을 확인하고 `AirDesk-Skill.exe`를 엽니다. 같은 계정의 스킬을 설치하고 [Wake 1.1.1 수신 창](wake.md)을 엽니다. 창을 열어 두면 이 PC가 요청을 받습니다.
- **창 없이 설치**하려면 위 실행 파일이 있는 폴더에서 다음 명령을 실행합니다. `--install`은 스킬을 설치하고 종료합니다. 로그인 자동 실행을 등록하지 않으므로 수신 대기는 별도로 시작합니다.

```powershell
$installer = (Resolve-Path -LiteralPath '.\AirDesk-Skill.exe').Path
$install = Start-Process -FilePath $installer -ArgumentList '--install' -WindowStyle Hidden -Wait -PassThru
if ($install.ExitCode -ne 0) { throw "스킬 설치 실패 ($($install.ExitCode))" }

$skill = Join-Path $HOME '.codex\skills\air-desk'
$ai = Join-Path $skill 'scripts\AirDeskAI.exe'
$air = Join-Path $env:ProgramFiles 'AirDesk\air-desk.exe'
Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $skill 'SKILL.md'), (Join-Path $skill 'agents\openai.yaml'), $ai
& $ai --help
```

[설치 코드](../wake/SkillInstall.cs)는 대상 세 파일을 사전에 확인합니다. 이미 같은 파일이면 유지하고, 해시가 확인된 이전 배포본만 교체합니다. 미등록 파일이나 사용자가 수정한 내용이 있으면 중단합니다. 종료 코드 2는 실행 환경 또는 인수, 3은 계정 권한, 5는 파일 접근·충돌·설치 검증을 확인하세요. `--install`은 Windows 서비스, 페어링, Codex MCP 등록, 대화 공통 지침을 변경하지 않습니다.

### 수신 대기

Wake가 이미 실행 중이면 아래 명령은 건너뜁니다. 창 없이 수신하려면 각 PC에서 아래 명령을 한 번 실행합니다. 같은 Windows 사용자 세션에서는 수신 창과 `listen`을 합쳐 하나만 실행할 수 있습니다. **양방향 진단에는 양쪽 모두 수신 대기가 필요합니다.** 명령을 실행한 터미널은 수신 기록을 한 줄씩 JSON으로 출력합니다. 다른 터미널이나 AI 세션에서 다음 절의 작업을 요청하세요.

```powershell
& "$HOME\.codex\skills\air-desk\scripts\AirDeskAI.exe" listen
```

`Ctrl+C` 또는 수신 창 닫기로 대기를 종료합니다. 자동 실행이 켜져 있으면 다음 로그인 때 Wake가 열립니다. 꺼져 있으면 로그인 후 Wake 또는 `listen`을 직접 시작합니다. 운영 서비스의 연결은 유지돼도 수신 도우미가 꺼져 있으면 자동 시험이 처리되지 않습니다. Windows 보안 확인이나 계정 인증이 필요할 때는 사용자가 직접 확인합니다.

## 2. 시험 환경 선택하기

먼저 이 계정에 등록된 상대가 시험 대상으로 지정된 PC와 일치하는지 확인합니다. `check`는 시험이 없는 대화에서도 작업을 생성하지 않고 실행할 수 있습니다.

```powershell
$ai = Join-Path $HOME '.codex\skills\air-desk\scripts\AirDeskAI.exe'
$air = Join-Path $env:ProgramFiles 'AirDesk\air-desk.exe'
$expected = Read-Host '등록된 상대 PC의 IPv4'
$state = & $ai check $expected | ConvertFrom-Json
if ($LASTEXITCODE -ne 0 -or $state.reachable -ne $true) { throw '상대 주소와 연결 상태를 확인하세요.' }
$state
```

실제 시험이 필요할 때만 `probe`를 한 번 실행합니다. 이 명령은 AirDesk 작업 기록에 남습니다.

```powershell
$probe = & $ai probe | ConvertFrom-Json
$probe
if ($LASTEXITCODE -ne 0 -or $probe.peer -ne $expected -or
    $probe.status -ne 'succeeded' -or $probe.receipt.ok -ne $true) {
    throw '원격 도우미의 응답을 확인하지 못했습니다. 기존 작업 ID를 확인하세요.'
}
$probe.receipt.detail
```

| 확인 결과 | 판단 |
| --- | --- |
| `reachable=true` | 지정한 주소와 일치하고 루프백이 아닌 연결에서 최근 20초 이내 응답이 있었습니다. |
| `wake=1.1.1`, `skill=…`, `cli=…` | 상대 도우미가 응답했습니다. `skill`은 상대의 `SKILL.md` SHA-256입니다. `cli`는 설치된 AirDeskAI.exe의 SHA-256입니다. 같은 배포본이면 두 해시를 모두 로컬 값과 대조합니다. |
| `files=yes` | 이 연결에서 파일 전송을 지원합니다. |
| `profiles=` | 사용 가능한 프로젝트 시험이 없습니다. 내장 진단과 지원되는 데이터 검사는 별도로 사용할 수 있습니다. |
| `profiles=api,lib` | 해당 이름으로 시험을 요청할 수 있습니다. 대상 프로젝트, 소스 버전과 빌드 상태를 별도로 확인합니다. |

로컬 계정의 공통 지침이 원격 우선이면 해당 작업을 수행할 수 있는 원격 환경을 먼저 선택합니다. 상대가 보낸 작업을 원래 PC로 다시 위임하지 않습니다. 필요한 실행 환경이 없으면 사유와 미검증 범위를 기록하고, 원격용 명령을 로컬에서 대신 실행하거나 테스트용 서비스를 임의로 설치하지 않습니다.

## 3. 목적에 맞는 시험 한 건 실행하기

| 명령 | 실행 위치와 확인할 결과 |
| --- | --- |
| `& $ai self` | 상대 PC가 서비스 상태, 실행 파일 SHA-256, 임시 파일 37바이트 쓰기·읽기·삭제 결과를 회신합니다. |
| `& $ai roundtrip` | 상대 PC가 진단 결과를 보낸 뒤 이 PC에 한 번 역으로 요청합니다. `id`와 `reverse`는 서로 다른 작업 ID이고, 양쪽 결과 `remote`·`local`과 `acknowledged=true`를 확인합니다. |
| `& $ai validate json $path` | 파일을 전송하고 상대가 검증합니다. `id`는 작업 ID, `file_id`는 전송 ID입니다. `receipt.detail`의 종류·크기·SHA-256·`deleted=true`를 확인합니다. |
| `& $ai profile api` | 상대 PC가 현지에서 등록한 `api` 시험을 실행합니다. `suite`, `exit=0`, `passed` 건수를 확인합니다. |
| `& $ai local-profiles` | 이 PC에서 상대에게 제공하는 프로필 이름만 읽습니다. |

`self`, `profile`, `validate`는 종료 코드 0, `status=succeeded`와 `receipt.ok=true`를 모두 확인합니다. `roundtrip`은 별도 결과 형식을 사용합니다. 역방향 요청의 두 ID를 `%LOCALAPPDATA%\AirDesk\last-reverse.txt`에 한 쌍만 기록하므로 한 번에 한 건씩 실행하세요. CLI는 이 파일에서 ID를 찾고 두 작업의 방향, 코드, 상태, 결과와 전달 확인을 다시 대조합니다. 두 결과에 각각 `codex=ack`가 있으면 해당 PC의 Codex 응답까지 확인한 것입니다. [Wake 기록](wake.md)에서 실패를 확인할 수 있습니다.

### 시험 데이터 검사

`$path`에는 사용자가 전송을 허용한 **1 MiB 이하의 비민감 시험 파일 한 개**를 지정합니다. `json`은 `.json`, `xml`은 `.xml` 파일의 UTF-8 구문을 검사합니다. XML의 DTD와 외부 참조를 허용하지 않습니다. `utf8`과 `sha256`은 `.txt`, `.csv`, `.md`, `.log`, `.json`, `.xml`에 사용할 수 있습니다. `sha256`은 내용의 구문 검사를 생략합니다.

[수신 도우미](../wake/Fixture.cs)는 정해진 형식의 검사 요청과 전송 제안의 ID·해시가 일치할 때만 임시 폴더로 받습니다. 저장된 파일의 크기와 해시를 다시 검사하고, 검증한 사본과 빈 임시 폴더를 삭제한 뒤 메모리에 읽은 내용을 검사합니다. 원본은 그대로 남습니다. 검사 실패나 중단 시에는 성공 응답을 근거로 한 삭제 확인이 불가능하므로 필요하면 수신 PC에서 해당 ID의 임시 경로를 점검합니다.

[일반 파일 전송](files.md)은 `& $air file --help`를 참조하세요. 수신 PC에서 `& $ai verify $path $hash`로 저장한 파일을 검증하고 `read`로 최대 64 KiB의 UTF-8 텍스트를 읽을 수 있습니다. `open-text`는 메모장 열기를 요청합니다. `open-approved`는 수신 PC 사용자가 `$HOME\.codex\air-desk-approved.sha256`에 SHA-256을 한 줄에 하나씩 미리 등록하고 실행을 위임한 EXE에만 사용합니다. 다운로드 표식을 유지하며 Windows가 실행 확인을 요구할 수 있습니다. 이 명령들은 수신 PC에서만 호출하며 상대가 지정한 경로를 실행하지 않습니다. `requested=true`는 열기를 요청했다는 뜻입니다.

## 4. 프로젝트 시험 등록하기

선택 기능입니다. **수신 PC에서 신뢰하는 프로젝트만 등록하세요.** 등록한 시험은 페어링한 상대가 이름으로 요청하면 별도 클릭 없이 로그인한 사용자의 권한으로 실행됩니다. 프로젝트의 빌드 스크립트와 시험 코드도 실행될 수 있으며 별도 격리 환경은 제공하지 않습니다. 작업 폴더의 쓰기 권한과 데이터 접근 범위를 점검하세요.

수신 사용자의 `$HOME\.codex\air-desk-tests.json`에 다음 형식으로 기록합니다. 경로는 실제로 준비한 프로젝트에 맞춥니다. UTF-8로 16 KiB까지 지원하며 이름은 영문 소문자로 시작하고 소문자·숫자·하이픈을 합쳐 24자까지입니다. 유효한 항목을 이름순으로 최대 12개 사용합니다.

```json
{
  "api": { "suite": "dotnet", "directory": "C:\\TrustedProjects\\Api.Tests" },
  "lib": { "suite": "cargo", "directory": "C:\\TrustedProjects\\Library" }
}
```

| 종류 | 수신 PC의 사전 준비 | 고정 실행 명령 |
| --- | --- | --- |
| `dotnet` | `%ProgramFiles%\dotnet\dotnet.exe`, 동일 폴더에 `.csproj` 한 개, 솔루션 파일 없음, 복원과 빌드를 마친 시험 | `dotnet test --no-build --no-restore --nologo --logger console;verbosity=minimal` |
| `cargo` | 사용자 rustup의 안정판 x64 MSVC 도구 체인, `Cargo.toml`과 `Cargo.lock`, 오프라인 의존성과 라이브러리 시험 | `cargo test --offline --locked --lib --color never` |

고정 디스크의 절대 경로만 사용합니다. 재분석 지점, AirDesk 전송 폴더, 잘못된 구성이나 미설치 도구는 목록에서 제외될 수 있습니다. `local-profiles`로 먼저 확인하고 발신 PC에서 `probe`로 대조하세요. 등록을 해제하려면 수신 사용자가 해당 항목을 제거합니다.

[프로필 실행기](../wake/Profiles.cs)는 최대 90초 동안 실행합니다. 종료 코드가 0이고 지원하는 영문 출력에서 통과 건수가 1건 이상 확인돼야 성공합니다. 원격 측에는 시험 이름과 종류, 상태, 통과 건수를 전달하며 프로젝트 경로나 원시 로그는 보내지 않습니다. 별칭으로 소스와 의존성이 동기화되지는 않습니다.

## 오류와 재시도

- `check`의 종료 코드 2는 상대 주소 불일치, 오프라인, 오래된 응답 등을 나타냅니다. `listen`의 코드 2는 기존 수신기가 있음을 뜻합니다. 기타 CLI 실패는 출력의 `error`와 작업 ID를 확인합니다.
- 시험 요청은 수신 시각 기준 최근 60초 이내에 생성돼야 하며 미래 시각은 30초까지 허용합니다. `expired`이면 두 PC의 시각과 대기 시간을 점검합니다. `roundtrip`의 진단 요청은 별도의 유효 기간을 따릅니다.
- `probe`는 약 12초, 나머지 시험의 첫 결과는 약 130초까지 기다립니다. `roundtrip`은 역방향 기록도 추가로 기다립니다. 시간 초과 시 발신 CLI는 여전히 대기 중인 최초 요청의 취소를 시도합니다. 수락한 시험은 계속 실행 중일 수 있습니다.
- 작업 ID가 있으면 `& $air job $id`로 상태·결과·`dirty`·`delivery_error`를 먼저 확인합니다. 전송 중단 시에는 `& $air file list`에서 전송 ID도 대조합니다. 이전 실행 결과를 확인하기 전에는 같은 시험을 다시 보내지 않습니다.
