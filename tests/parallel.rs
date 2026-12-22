//! Black-box comparison against either release executable. Run with
//! cargo test --locked --release --test parallel -- --ignored --nocapture
//! AIRDESK_BENCH_EXE may point to the original pc-control.exe.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    env, fs, io,
    net::TcpListener,
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeClient},
    task::JoinSet,
    time::{sleep, timeout},
};
use windows_sys::Win32::{
    Foundation::FILETIME,
    System::{Threading::GetProcessTimes, WindowsProgramming::QueryProcessCycleTime},
};

struct Node {
    child: Child,
    pipe: String,
    dir: PathBuf,
}

impl Drop for Node {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Node {
    fn launch(exe: &Path, dir: PathBuf) -> Result<Self> {
        let config: Value = serde_json::from_slice(&fs::read(dir.join("config.json"))?)?;
        let id = config["instance"].as_str().context("missing instance")?;
        let prefix = if exe
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("pc-control"))
        {
            "PCControl"
        } else {
            "AirDesk"
        };
        let child = Command::new(exe)
            .arg("--dir")
            .arg(&dir)
            .arg("demo")
            .stdin(Stdio::null())
            .spawn()?;
        Ok(Self {
            child,
            pipe: format!(r"\\.\pipe\{prefix}-{id}"),
            dir,
        })
    }

    async fn connect(&self) -> Result<NamedPipeClient> {
        loop {
            match ClientOptions::new().security_qos_flags(0).open(&self.pipe) {
                Ok(pipe) => return Ok(pipe),
                // The server is starting or racing to create the next instance.
                Err(e) if matches!(e.raw_os_error(), Some(2 | 231)) => {
                    sleep(Duration::from_millis(1)).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    async fn status(&self) -> Result<Value> {
        exchange(self.connect().await?, &json!({"op":"status"})).await
    }

    fn cpu(&self) -> Result<(u64, u64)> {
        let handle = self.child.as_raw_handle();
        let [mut start, mut end, mut kernel, mut user] = [FILETIME::default(); 4];
        let mut cycles = 0;
        // SAFETY: the child handle is borrowed for both calls. All output pointers
        // refer to distinct, initialized values of the Win32 argument types.
        unsafe {
            if GetProcessTimes(handle, &mut start, &mut end, &mut kernel, &mut user) == 0
                || QueryProcessCycleTime(handle, &mut cycles) == 0
            {
                return Err(io::Error::last_os_error().into());
            }
        }
        let ticks = |t: FILETIME| ((t.dwHighDateTime as u64) << 32) | t.dwLowDateTime as u64;
        Ok((ticks(kernel) + ticks(user), cycles))
    }
}

async fn exchange(mut pipe: NamedPipeClient, request: &Value) -> Result<Value> {
    let body = serde_json::to_vec(request)?;
    pipe.write_u32(body.len() as u32).await?;
    pipe.write_all(&body).await?;
    let len = pipe.read_u32().await? as usize;
    ensure!((1..=3 * 1024 * 1024).contains(&len), "bad IPC frame length");
    let mut bytes = vec![0; len];
    pipe.read_exact(&mut bytes).await?;
    let mut response: Value = serde_json::from_slice(&bytes)?;
    ensure!(response.get("value").is_some(), "IPC error: {response}");
    Ok(response["value"].take())
}

fn pair(exe: &Path, root: &Path, sid: &str) -> Result<[Node; 2]> {
    let port = TcpListener::bind(("127.0.0.1", 0))?
        .local_addr()?
        .port()
        .to_string();
    let a = root.join("left");
    let b = root.join("right");
    let run = |dir: &Path, args: &[&str]| -> Result<()> {
        let out = Command::new(exe)
            .arg("--dir")
            .arg(dir)
            .args(args)
            .output()?;
        ensure!(
            out.status.success(),
            "{args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        Ok(())
    };
    for dir in [&a, &b] {
        run(
            dir,
            &[
                "init",
                "--operator-sid",
                sid,
                "--local-ip",
                "127.0.0.1",
                "--port",
                &port,
                "--loopback",
            ],
        )?;
    }
    for (dir, other) in [(&a, &b), (&b, &a)] {
        run(
            dir,
            &[
                "pair",
                "--key",
                other.join("device.pcpeer").to_str().context("path")?,
            ],
        )?;
    }
    Ok([Node::launch(exe, a)?, Node::launch(exe, b)?])
}

// Wall time in ms, throughput, combined kernel + user CPU time in ms, cycles.
type Sample = [f64; 4];

async fn measure(nodes: &[Node; 2], count: usize) -> Result<Sample> {
    for node in nodes {
        loop {
            let status = node.status().await?;
            if status["link"]["online"] == true && status["link"]["peer_resources"].is_object() {
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }
    }
    // Exclude process startup, TLS negotiation, pipe connection retries and
    // payload generation. Each independent client submits exactly one request.
    let mut clients = Vec::with_capacity(2 * count);
    for i in 0..count {
        for (side, node) in nodes.iter().enumerate() {
            let instruction = format!("{side}/{i:03} {}", "x".repeat(506));
            clients.push((
                side,
                node.connect().await?,
                json!({"op":"request", "kind":"note", "instruction":instruction}),
            ));
        }
    }
    let cpu = || -> Result<(u64, u64)> {
        let a = nodes[0].cpu()?;
        let b = nodes[1].cpu()?;
        Ok((a.0 + b.0, a.1 + b.1))
    };
    let mut sent = [Vec::new(), Vec::new()];
    let mut tasks = JoinSet::new();
    let before = cpu()?;
    let start = Instant::now();
    for (side, pipe, request) in clients {
        tasks.spawn(async move {
            let mut entry = exchange(pipe, &request).await?;
            ensure!(
                entry["job"]["instruction"] == request["instruction"],
                "incorrect reply"
            );
            Ok::<_, anyhow::Error>((side, entry["job"].take()))
        });
    }
    while let Some(result) = tasks.join_next().await {
        let (side, job) = result??;
        sent[side].push(job);
    }
    loop {
        let (left, right) = tokio::try_join!(nodes[0].status(), nodes[1].status())?;
        ensure!(
            left["link"]["online"] == true && right["link"]["online"] == true,
            "link lost"
        );
        if [left, right]
            .iter()
            .all(|s| s["unsent"] == 0 && s["inbox"] == count)
        {
            break;
        }
        sleep(Duration::from_millis(2)).await;
    }
    let elapsed = start.elapsed().as_secs_f64();
    let after = cpu()?;

    // Independently verify exact cross-delivery, durable ACKs, no NACKs and
    // no duplicates after stopping the clock. A fast but lossy run must fail.
    for (side, node) in nodes.iter().enumerate() {
        let inbox = exchange(node.connect().await?, &json!({"op":"inbox"})).await?;
        let jobs = inbox["jobs"].as_array().context("missing inbox")?;
        ensure!(jobs.len() == count, "wrong inbox count");
        let records: Value = serde_json::from_slice(&fs::read(node.dir.join("run/state.json"))?)?;
        ensure!(
            records.as_object().is_some_and(|r| r.len() == 2 * count),
            "wrong ledger size"
        );
        for job in sent.iter().flatten() {
            let id = job["id"].as_str().context("missing job ID")?;
            let entry = &records[id];
            ensure!(
                job["status"] == "pending"
                    && entry["job"] == *job
                    && entry["dirty"] == false
                    && entry["delivery_error"].is_null(),
                "bad record {id}"
            );
        }
        ensure!(
            sent[1 - side].iter().all(|job| jobs.contains(job)),
            "cross-delivery mismatch"
        );
        ensure!(node.status().await?["unsent"] == 0, "unstable ACK");
    }
    Ok([
        elapsed * 1000.,
        2. * count as f64 / elapsed,
        (after.0 - before.0) as f64 / 10_000.,
        (after.1 - before.1) as f64,
    ])
}

fn report(label: &str, [wall, rate, cpu, cycles]: Sample) {
    println!("{label} wall_ms={wall:.3} jobs_per_sec={rate:.2} cpu_ms={cpu:.3} cycles={cycles:.0}");
}

#[tokio::test]
#[ignore = "explicit two-process load benchmark"]
async fn parallel_delivery() -> Result<()> {
    let exe = env::var_os("AIRDESK_BENCH_EXE").map_or_else(
        || PathBuf::from(env!("CARGO_BIN_EXE_air-desk")),
        PathBuf::from,
    );
    let rounds: usize = env::var("AIRDESK_BENCH_ROUNDS")
        .unwrap_or_else(|_| "5".into())
        .parse()?;
    let count: usize = env::var("AIRDESK_BENCH_JOBS")
        .unwrap_or_else(|_| "16".into())
        .parse()?;
    ensure!(
        (1..=100).contains(&rounds) && (1..=48).contains(&count),
        "use 1–100 rounds and 1–48 jobs per direction"
    );
    let who = Command::new(
        PathBuf::from(env::var_os("SystemRoot").context("missing SystemRoot")?)
            .join("System32/whoami.exe"),
    )
    .args(["/user", "/fo", "csv", "/nh"])
    .output()?;
    let user = String::from_utf8_lossy(&who.stdout);
    let sid = user
        .split('"')
        .find(|s| s.starts_with("S-1-"))
        .context("missing SID")?;
    println!(
        "exe={} jobs_per_side={count} bytes_per_job=512",
        exe.display()
    );
    let mut samples = Vec::with_capacity(rounds);
    for round in 1..=rounds {
        let root = tempfile::tempdir()?;
        let nodes = pair(&exe, root.path(), sid)?;
        let sample = timeout(Duration::from_secs(30), measure(&nodes, count))
            .await
            .context("loopback trial timed out")??;
        report(&format!("round={round}"), sample);
        samples.push(sample);
    }
    let median = std::array::from_fn(|i| {
        samples.sort_by(|a, b| a[i].total_cmp(&b[i]));
        (samples[(rounds - 1) / 2][i] + samples[rounds / 2][i]) / 2.
    });
    report("median", median);
    Ok(())
}
