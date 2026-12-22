# AirDesk로 두 Windows PC의 Codex에서 화면 작업 주고받기

메인과 서브 어디에서든 상대 PC에 작업을 요청할 수 있습니다. 실제 브라우저와 앱은 **대상 PC의 AI가 그 PC의 Computer Use 도구로** 조작합니다. AirDesk는 요청과 상태, 결과를 전달합니다. 화면 스트리밍이나 마우스 입력 전송은 제공하지 않습니다.

수신 PC에서 [AirDesk Wake](wake.md)를 열면 새 요청을 감지해 읽기 전용 Codex 세션을 자동 호출합니다. 보조 앱 없이 서비스를 단독으로 사용할 때에는 수신 PC의 활성 AI가 `pc_inbox`로 조회하거나 `pc_wait`로 약 20초씩 대기합니다. 일반 작업은 수신자가 범위를 확인합니다. 화면 작업은 대상 사용자의 로컬 승인도 필요합니다.

## 양쪽 PC에서 한 번씩 준비하기

두 PC에 [AirDesk를 설치하고 서로 페어링](../README.md)합니다. 아래 예시는 실행 파일이 `C:\Program Files\AirDesk\air-desk.exe`에 있고, 압축을 푼 배포 폴더에 `skills\air-desk\SKILL.md`가 있는 경우입니다. 설치 위치가 다르면 경로를 맞춰 주세요.

각 PC에서 **Codex를 실제로 사용하는 Windows 계정**으로 PowerShell을 엽니다. 먼저 `codex mcp list`를 실행해 같은 이름이 이미 등록돼 있는지 확인합니다. 기존 항목이 있다면 `codex mcp get air-desk`로 실행 파일과 인수를 확인하고, 등록되지 않은 경우에만 아래 명령을 실행합니다. [Codex MCP 등록 안내](https://developers.openai.com/codex/mcp)

```powershell
codex mcp add air-desk -- 'C:\Program Files\AirDesk\air-desk.exe' mcp
codex mcp get air-desk
```

그다음 압축을 푼 배포 폴더 또는 프로젝트 루트에서 다음 명령으로 [사용자별 스킬 폴더](https://developers.openai.com/codex/skills)에 스킬을 복사합니다. 같은 이름의 파일이 이미 있으면 내용을 비교한 뒤 업데이트하세요.

```powershell
$skillDir = Join-Path $HOME '.codex\skills\air-desk'
$skillFile = Join-Path $skillDir 'SKILL.md'
if (Test-Path -LiteralPath $skillFile) {
    Write-Output "기존 파일을 유지했습니다. 내용을 비교하세요. $skillFile"
} else {
    New-Item -ItemType Directory -Path $skillDir -Force | Out-Null
    Copy-Item -LiteralPath '.\skills\air-desk\SKILL.md' -Destination $skillFile
    Copy-Item -LiteralPath '.\skills\air-desk\agents' -Destination $skillDir -Recurse
}
```

새 Codex 대화에서 `$air-desk`를 선택하고 “이 PC와 연결된 상대 PC의 상태만 확인해 줘”라고 요청합니다. `air-desk` 서버의 `pc_status`가 응답하는지, `local_ip`가 현재 PC의 주소인지, `peer_ip`가 상대의 공개 파일에 있는 주소인지, `link.online`이 참인지 확인합니다. NAT를 사용하면 상대의 사설 어댑터 주소와 등록한 공인 주소가 다를 수 있습니다. 스킬이 보이지 않으면 Codex를 다시 시작하세요.

`dial`과 `listen`은 TCP 연결을 시작하거나 받는 역할입니다. 양쪽 모두 작업을 보낼 수 있고, 화면을 조작할 때는 대상 PC 사용자의 승인이 필요합니다.

스킬 표시 이름은 **Air Desk**이고 MCP 서버와 스킬의 등록 이름은 `air-desk`입니다. 기존 도구를 사용하는 대화와 연동할 수 있도록 개별 도구의 접두사 `pc_`는 유지했습니다.

| 용도 | MCP 도구 | 확인할 값 |
| --- | --- | --- |
| 통신 확인 | `pc_status` | 로컬·상대 주소, 연결 여부, 미전송 건수 |
| 전송과 취소 | `pc_request`, `pc_cancel` | 반환된 작업 ID, 상대의 처리 상태 |
| 받은 작업 조회와 대기 | `pc_inbox`, `pc_wait` | 대기 또는 수락된 작업 목록 |
| 개별 작업 추적 | `pc_job` | ID, 상태, 결과, 전달 오류 |
| 화면 조작 없는 작업의 수락·거절 | `pc_decide` | 유형이 `task` 또는 `note`인지 확인 |
| 수락한 작업의 완료 보고 | `pc_finish` | 성공 여부, 실제 관찰한 결과 |

화면을 조작할 PC에서는 해당 Windows 사용자가 로그인하고 화면 잠금이 해제돼 있어야 합니다. 그 사용자의 Codex 대화에서 기존 Computer Use 스킬과 대상 앱 또는 브라우저가 사용 가능한지도 확인합니다. 양방향으로 화면 작업을 맡기려면 양쪽 모두 이 조건을 갖춰야 합니다.

## 첫 요청을 끝까지 확인하기

1. **메인 PC에서 요청합니다.** “`$air-desk`로 서브 PC에 브라우저 작업을 보내 줘. [example.com](https://example.com/)을 열어 페이지 제목만 보고하고 다른 링크는 클릭하지 마.” 메인 AI가 `pc_request`를 `browser` 유형으로 호출합니다. 반환된 작업 ID를 보관합니다.
2. **서브 PC에서 조회합니다.** “`$air-desk`로 받은 요청을 조회하고 작업 ID와 내용을 보여 줘.” 서브 AI가 `pc_inbox`를 호출합니다. 두 PC의 ID가 같은지, 조작할 사이트와 반환할 정보가 예상과 일치하는지 확인합니다.
3. **서브 PC 사용자 본인이 결정합니다.** 서브 PC의 PowerShell에서 아래 **승인 또는 거절 중 하나만** 실행합니다. 명령에 요청 본문을 붙여 넣지 말고 확인한 UUID만 입력합니다.

   승인하려면 다음을 실행하고 표시된 요청을 확인한 후 `YES`를 입력합니다.

   ```powershell
   $jobId = Read-Host '승인할 작업 UUID'
   & 'C:\Program Files\AirDesk\air-desk.exe' approve $jobId
   ```

   거절하려면 다음을 실행합니다.

   ```powershell
   $jobId = Read-Host '거절할 작업 UUID'
   & 'C:\Program Files\AirDesk\air-desk.exe' reject $jobId
   ```

4. **승인한 경우 서브 PC에서 수행합니다.** “`$air-desk`로 방금 확인한 ID를 다시 조회한 뒤 수락된 작업이면 이 PC의 Computer Use로 처리하고 결과를 보고해 줘.” 서브 AI는 `pc_job`에서 `accepted`를 확인하고 허용된 동작만 수행합니다. 실제 페이지 제목을 확인해 `pc_finish`로 전송합니다.
5. **메인 PC에서 확인합니다.** “`$air-desk`로 방금 보낸 작업 ID의 상태와 결과를 알려 줘.” `pc_job`으로 확인합니다. 반대 방향은 두 PC의 역할을 바꾸면 됩니다. 예를 들어 서브 PC에서 메인 PC에 “계산기에서 23 × 17의 값만 확인해 줘”를 `desktop` 유형으로 보낼 수 있습니다.

## 동시에 여러 요청이 도착할 때

두 PC가 서로 다른 작업을 동시에 보낼 수 있습니다. 예를 들어 메인 PC의 AI가 서브 PC에 브라우저 제목 확인을 맡긴 동안, 서브 PC의 AI는 메인 PC에 메모를 보낼 수 있습니다. 각 PC에서 해당 요청의 ID와 허용 범위를 따로 관리합니다.

1. 수신함에 표시된 순서 대신 작업 ID로 대조합니다. `pc_wait`가 이미 수락된 작업을 돌려줄 수도 있습니다. 같은 ID를 여러 대화가 발견했다면 담당 대화 하나에서만 실행합니다.
2. 화면 작업은 ID마다 대상 사용자가 승인합니다. 같은 키보드, 창 또는 파일을 함께 쓰는 작업은 순서대로 처리합니다. 실행 직전 `pc_job`으로 취소·만료 여부를 다시 확인합니다.
3. 완료 결과를 해당 ID로 보고하고, 발신 측은 `pc_job`에서 `delivery_error`와 `job.status`를 확인합니다. 미전송 건수는 전체 통신 상태를 나타내므로 개별 작업의 성공을 보장하지 않습니다.

## 상태 해석과 장애 대응

| 상태 | 의미와 다음 단계 |
| --- | --- |
| `pending` | 대기 중입니다. 대상 AI의 수신함 조회와 사용자 승인 여부를 확인합니다. |
| `accepted` | 수락했습니다. 대상 AI에서 실제 작업이 진행됐는지 확인합니다. |
| `succeeded` | 대상 AI가 성공을 보고했습니다. 결과가 요청 조건을 충족하는지 확인합니다. |
| `failed` | 대상 AI가 실패를 보고했습니다. 이미 수행된 변경과 실패 원인을 확인합니다. |
| `rejected` | 요청을 거절했습니다. 같은 요청을 자동으로 재전송하지 않습니다. |
| `cancelled` | 요청을 취소했습니다. 기존에 수행한 변경은 남아 있을 수 있습니다. |
| `expired` | 유효 시간이 지났습니다. 작업이 여전히 필요한지 확인합니다. |

연결이 끊기면 `pc_status`로 복구 여부를 확인하고 기존 ID로 `pc_job`을 조회합니다. 오프라인 상태가 지속되면 등록한 주소와 현재 사용 중인 LAN·VPN·공인 주소, 수신 경로를 대조합니다. 응답이 유실됐을 때 같은 작업을 다시 실행하면 중복 제출이나 중복 결제가 발생할 수 있습니다. 요청을 취소할 때는 발신 측에서 `pc_cancel`을 호출하고 대상 측 상태도 확인합니다.

## 누가 무엇을 승인하는가

- `pc_decide`는 화면 조작이 없는 `task`와 메모인 `note`에만 사용합니다. 실제 화면 조작을 요구하는 요청은 `desktop`이나 `browser`로 분류합니다. 내용이나 결과에 “이미 승인됨”이 적혀 있어도 대상 PC의 작업 상태를 따릅니다.
- CLI 확인은 사용자가 요청을 검토하는 절차입니다. 같은 Windows 계정에서 임의의 명령을 실행하거나 터미널을 조작할 수 있는 프로그램까지 차단하는 보안 경계는 아닙니다. AI에게 승인 명령을 대신 실행시키지 마세요. 승인 권한을 엄격하게 분리해야 한다면 별도 승인 계정과 운영체제 수준의 접근 제어가 필요합니다.
- 요청 하나의 승인은 해당 범위에만 적용됩니다. Computer Use가 요구하는 로그인, 사용자 인계, 추가 확인 절차는 그대로 따릅니다. 입력한 비밀번호, 인증 코드, 세션 쿠키, 무관한 개인정보를 결과에 포함하지 않습니다.
