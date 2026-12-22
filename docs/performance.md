# AirDesk 0.2.0 병렬 처리 성능

2026년 12월 22일 Windows 11 Home x64 빌드 26300, AMD Ryzen AI 5 435(논리 프로세서 12개)에서 측정했습니다. 주 지표는 **두 방향의 마지막 전달 확인을 저장할 때까지의 경과 시간 중앙값**입니다. 목표는 원본 대비 50% 이상 단축입니다. 부하 지표로 두 프로세스의 CPU 사이클 합계도 비교했습니다.

| 동시 요청 | 원본 → AirDesk, ms | 경과 시간 감소 | 처리량, 건/초 | CPU 사이클 중앙값 | 사이클 감소 |
| --- | ---: | ---: | ---: | ---: | ---: |
| 16 + 16 | 346.766 → 22.088 | **93.63%** | 92.28 → 1,448.73 | 1,184,923,403 → 42,728,770 | 96.39% |
| 32 + 32 | 844.418 → 30.556 | **96.38%** | 75.79 → 2,094.54 | 3,074,898,046 → 42,905,422 | 98.60% |

각 조합을 5회씩 측정해 총 20회, 960건을 검증했습니다. 감소율은 `100 × (1 − 변경 후 중앙값 / 원본 중앙값)`입니다. 처리량은 한 회의 전체 요청 수를 경과 초로 나눈 값입니다. 두 부하 수준 모두 목표를 넘었습니다.

## 측정 범위

- 원본은 최초 커밋 `719de1e`의 PC Control 0.1.0입니다. 두 프로그램을 같은 PC와 Rust 1.100.0 MSVC 환경에서 각각 잠긴 의존성으로 릴리스 빌드했습니다. 기존에 배포된 실행 파일로 수행한 사전 측정은 위 수치에서 제외했습니다.
- [시험 코드](../tests/parallel.rs)는 매번 새 임시 폴더와 키 두 쌍을 만들고, 독립된 Windows 프로세스 두 개가 루프백 TCP 위에서 상호 TLS 연결을 맺도록 합니다. 서비스 등록, 실제 계정의 작업 이력, 운영 키를 사용하지 않습니다.
- 양쪽의 초기 상태 교환과 요청별 로컬 파이프 연결이 끝난 후 측정을 시작합니다. 각 클라이언트가 512바이트 메모를 한 건씩 동시에 보냅니다. 로컬 응답을 모두 받고 양쪽이 온라인이면서 각 수신함이 기대한 수만큼 채워지고 미확인 건수가 0이면 측정을 마칩니다. 상태 조회 사이에는 2ms 대기합니다.
- 측정 뒤 양쪽 수신함과 실제 `run/state.json`에서 모든 ID·본문·상태의 일치, 정확한 건수, `dirty=false`, 전달 오류 부재를 검증합니다. 연결이 끊기거나 누락이 있으면 시험이 실패합니다.
- CPU 시간은 두 자식 프로세스의 커널 및 사용자 시간을 합산했습니다. 짧은 시험에서 Windows 계수 해상도 때문에 0ms가 나올 수 있습니다. CPU 부하 비교에는 `QueryProcessCycleTime`을 사용했습니다. 사이클은 같은 시스템에서 소비한 작업량의 참고값입니다. CPU 사용률이나 전력량으로 환산하지 않았습니다.
- 실험에는 프로세스 기동, 최초 연결, 실제 인터넷 지연, AI 추론, 화면 조작, 승인과 작업 완료 보고 시간이 포함되지 않습니다. 모의 작업을 연속 몇 시간 동안 수행한 결과도 아닙니다. 값은 디스크와 네트워크, 전원 상태 및 스케줄러에 따라 달라집니다.

## 개선을 만든 변경

| 원본 동작 | 변경 후 동작 | 확인 방법 |
| --- | --- | --- |
| 도착할 때마다 레코드 전체를 복제하고 작은 쓰기를 반복 | 변경이 없는 조회는 그대로 읽고, 한 묶음에서 바뀐 항목만 복사한 뒤 64 KiB 버퍼로 한 번 저장 | 실패 주입 및 저장 횟수 시험 |
| 동기 파일 I/O가 비동기 런타임에서 잠금 유지 | 전용 작업자가 저장 순서를 관리하고 디스크 반영 후 결과와 수신 확인 반환 | 커밋 실패 시 응답·조회·알림 누출 여부 확인 |
| 요청 알림마다 자원 상태와 미확인 작업 전체를 재전송 | 연결별로 보낸 ID와 상태를 기억하고, 상태 변경이나 재시도 시점에 전송 | 재연결·하트비트·상태 변경 시험 |
| 프레임마다 길이와 본문을 별도 쓰기 후 플러시 | 프레임 경계를 유지하며 묶어 쓰고 한 번 플러시 | 가짜 출력 스트림의 쓰기와 플러시 횟수 검사 |
| MCP 대기 중 1초마다 재조회하며 동일 세션 차단 | 커밋 알림을 구독하고 독립 요청 병행 | 대기 포화 중 상태 조회, EOF 및 부분 입력 시험 |

위 표의 개별 변경별 기여율은 분리 측정하지 않았습니다. 여러 요청을 한 번에 처리해도 소모 자원은 존재합니다. 큐와 동시 실행 상한은 [설계 문서](implementation.md)에서 확인할 수 있습니다.

## 재현

저장소 루트에서 실행합니다. `target/baseline-source`는 비어 있는 새 경로를 사용합니다. 원본 이름으로 파이프 접두사를 구분하므로 실행 파일 이름을 바꾸지 않습니다.

```powershell
cargo build --locked --release
git archive --format=zip --output=target/baseline.zip 719de1e
Expand-Archive -LiteralPath target/baseline.zip -DestinationPath target/baseline-source
cargo build --locked --release --manifest-path target/baseline-source/Cargo.toml --target-dir target

$env:AIRDESK_BENCH_ROUNDS = '5'
foreach ($n in 16,32) {
    $env:AIRDESK_BENCH_JOBS = "$n"
    foreach ($exe in 'pc-control.exe','air-desk.exe') {
        $env:AIRDESK_BENCH_EXE = (Resolve-Path "target/release/$exe").Path
        cargo test --locked --release --test parallel -- --ignored --nocapture
        if ($LASTEXITCODE -ne 0) { throw "Benchmark failed for $exe" }
    }
}
Remove-Item Env:AIRDESK_BENCH_EXE,Env:AIRDESK_BENCH_JOBS,Env:AIRDESK_BENCH_ROUNDS
```

## 실행 기록

아래는 동일 시험이 출력한 결과입니다. 파일 위치와 사용자 이름은 제외했습니다. `before`는 원본, `after`는 AirDesk, 숫자는 방향별 동시 요청 수입니다.

```text
[before-16]
round=1 wall_ms=346.766 jobs_per_sec=92.28 cpu_ms=640.625 cycles=1242587247
round=2 wall_ms=338.219 jobs_per_sec=94.61 cpu_ms=609.375 cycles=1192071066
round=3 wall_ms=458.951 jobs_per_sec=69.72 cpu_ms=546.875 cycles=1184923403
round=4 wall_ms=437.219 jobs_per_sec=73.19 cpu_ms=562.500 cycles=1120727873
round=5 wall_ms=326.888 jobs_per_sec=97.89 cpu_ms=546.875 cycles=1175818658
median wall_ms=346.766 jobs_per_sec=92.28 cpu_ms=562.500 cycles=1184923403
[after-16]
round=1 wall_ms=31.297 jobs_per_sec=1022.46 cpu_ms=15.625 cycles=43241946
round=2 wall_ms=32.242 jobs_per_sec=992.49 cpu_ms=0.000 cycles=42728770
round=3 wall_ms=22.088 jobs_per_sec=1448.73 cpu_ms=31.250 cycles=36992661
round=4 wall_ms=15.936 jobs_per_sec=2008.02 cpu_ms=0.000 cycles=43892630
round=5 wall_ms=15.860 jobs_per_sec=2017.62 cpu_ms=31.250 cycles=35773509
median wall_ms=22.088 jobs_per_sec=1448.73 cpu_ms=15.625 cycles=42728770
[before-32]
round=1 wall_ms=828.897 jobs_per_sec=77.21 cpu_ms=1437.500 cycles=3055733692
round=2 wall_ms=1330.222 jobs_per_sec=48.11 cpu_ms=1812.500 cycles=3493843301
round=3 wall_ms=792.957 jobs_per_sec=80.71 cpu_ms=1453.125 cycles=2945202805
round=4 wall_ms=844.418 jobs_per_sec=75.79 cpu_ms=1593.750 cycles=3074898046
round=5 wall_ms=893.696 jobs_per_sec=71.61 cpu_ms=1578.125 cycles=3260966545
median wall_ms=844.418 jobs_per_sec=75.79 cpu_ms=1578.125 cycles=3074898046
[after-32]
round=1 wall_ms=16.210 jobs_per_sec=3948.08 cpu_ms=15.625 cycles=39118404
round=2 wall_ms=30.556 jobs_per_sec=2094.54 cpu_ms=78.125 cycles=41768097
round=3 wall_ms=31.087 jobs_per_sec=2058.77 cpu_ms=0.000 cycles=43560112
round=4 wall_ms=31.537 jobs_per_sec=2029.35 cpu_ms=0.000 cycles=47448319
round=5 wall_ms=16.166 jobs_per_sec=3959.02 cpu_ms=0.000 cycles=42905422
median wall_ms=30.556 jobs_per_sec=2094.54 cpu_ms=0.000 cycles=42905422
```
