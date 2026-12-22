//! Black-box, two independent Windows processes. No installed service, no real network.
use serde_json::{Value, json};
use std::{
    io::Write,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};
fn binary(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_air-desk"));
    c.arg("--dir").arg(dir);
    c
}
fn output(dir: &Path, args: &[&str]) -> String {
    let p = binary(dir).args(args).output().unwrap();
    assert!(
        p.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&p.stderr)
    );
    String::from_utf8(p.stdout).unwrap().trim().to_owned()
}
fn get(dir: &Path, args: &[&str]) -> Value {
    serde_json::from_str(&output(dir, args)).unwrap()
}
fn wait(dir: &Path, args: &[&str], ok: impl Fn(&Value) -> bool) -> Value {
    let start = Instant::now();
    loop {
        let p = binary(dir).args(args).output().unwrap();
        if let Ok(v) = serde_json::from_slice(&p.stdout)
            && ok(&v)
        {
            return v;
        }
        assert!(
            start.elapsed() < Duration::from_secs(18),
            "timeout {args:?} {p:?}"
        );
        sleep(Duration::from_millis(150));
    }
}
struct Demo(Child);
impl Drop for Demo {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn start(dir: &Path) -> Demo {
    Demo(
        binary(dir)
            .arg("demo")
            .stdin(Stdio::null())
            .spawn()
            .unwrap(),
    )
}

fn mcp(dir: &Path, name: &str, args: Value) -> Value {
    let mut child = binary(dir)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let mut input = child.stdin.take().unwrap();
        for msg in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":name,"arguments":args}}),
        ] {
            writeln!(input, "{msg}").unwrap();
        }
    }
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let lines: Vec<Value> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[1]["result"]["tools"].as_array().unwrap().len(), 8);
    lines[2]["result"].clone()
}

fn verify_files(a: &Path, b: &Path) {
    let source = a.join("왕복 확인.txt");
    let content: Vec<u8> = (0..=255).cycle().take(1_048_659).collect();
    std::fs::write(&source, &content).unwrap();
    let back = b.join("empty.txt");
    std::fs::write(&back, []).unwrap();
    // Both offers must be active before either user accepts.
    let sent = get(a, &["file", "send", source.to_str().unwrap()]);
    let reverse = get(b, &["file", "send", back.to_str().unwrap()]);
    for (to, from, offer, expected) in [(b, a, sent, content.as_slice()), (a, b, reverse, &[])] {
        let id = offer["id"].as_str().unwrap();
        let hash = offer["sha256"].as_str().unwrap();
        let listing = wait(to, &["file", "list"], |v| v["incoming"]["id"] == id);
        assert_eq!(listing["incoming"]["state"], "offered");
        assert_eq!(listing["incoming"]["sha256"], hash);
        let folder = to.join(format!("AirDesk-{id}"));
        assert!(!folder.exists());
        let args = [
            "file",
            "accept",
            id,
            "--directory",
            to.to_str().unwrap(),
            "--sha256",
        ];
        assert!(
            !binary(to)
                .args(args)
                .arg("0".repeat(64))
                .output()
                .unwrap()
                .status
                .success()
        );
        assert!(!folder.exists());
        let mut args = args.to_vec();
        args.push(hash);
        let received = get(to, &args);
        assert_eq!(received["state"], "saved");
        let name = received["path"].as_str().unwrap();
        assert!(Path::new(name).starts_with(&folder));
        assert_eq!(std::fs::read(name).unwrap(), expected);
        assert!(
            std::fs::read_to_string(format!("{name}:Zone.Identifier"))
                .unwrap()
                .contains("ZoneId=3")
        );
        wait(from, &["file", "list"], |v| {
            v["outgoing"]["state"] == "saved"
        });
        assert!(!binary(to).args(args).output().unwrap().status.success());
    }
    let sent = get(a, &["file", "send", source.to_str().unwrap()]);
    let id = sent["id"].as_str().unwrap();
    wait(b, &["file", "list"], |v| v["incoming"]["id"] == id);
    get(b, &["file", "decline", id]);
    wait(a, &["file", "list"], |v| {
        v["outgoing"]["state"] == "declined"
    });
    assert!(!b.join(format!("AirDesk-{id}")).exists());
}

#[test]
fn full_duplex_reconnect_and_mcp() {
    let tmp = tempfile::tempdir().unwrap();
    let a = tmp.path().join("main");
    let b = tmp.path().join("sub");
    let exe = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32/whoami.exe");
    let who = Command::new(exe)
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&who.stdout);
    let sid = s.split('"').find(|x| x.starts_with("S-1-")).unwrap();
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
        .to_string();
    let init = |d: &Path| {
        output(
            d,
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
        )
    };
    let apin = init(&a);
    let bpin = init(&b);
    assert!(
        !binary(&a)
            .args(["pair", "--key"])
            .arg(b.join("device.pcpeer"))
            .args(["--fingerprint", &apin])
            .output()
            .unwrap()
            .status
            .success()
    );
    assert!(!a.join("peer.der").exists());
    for (dir, other, fp) in [(&a, &b, bpin), (&b, &a, apin)] {
        output(
            dir,
            &[
                "pair",
                "--key",
                other.join("device.pcpeer").to_str().unwrap(),
                "--fingerprint",
                &fp,
            ],
        );
    }
    let sub = start(&b);
    let _main = start(&a);
    wait(&a, &["status"], |s| {
        s["link"]["online"] == true && s["link"]["revision"] != 0
    });
    let status = get(&a, &["status"]);
    assert_eq!(status["link"]["files"], true);
    verify_files(&a, &b);
    assert!(
        status["link"]["peer_resources"]["logical_cpus"]
            .as_u64()
            .unwrap()
            >= 1
    );
    assert_ne!(status["node"], get(&b, &["status"])["node"]);
    let j = get(&a, &["request", "task", "테스트 작업"]);
    assert_eq!(mcp(&b, "pc_wait", json!({}))["isError"], false);
    let id = j["job"]["id"].as_str().unwrap();
    wait(&b, &["inbox"], |v| v["jobs"][0]["id"] == id);
    assert_eq!(
        mcp(&b, "pc_decide", json!({"id":id,"accept":true}))["isError"],
        false
    );
    wait(&a, &["job", id], |v| v["job"]["status"] == "accepted");
    get(&b, &["finish", id, "ok"]);
    wait(&a, &["job", id], |v| v["job"]["result"] == "ok");
    let j = get(&b, &["request", "browser", "read test title"]);
    let ui = j["job"]["id"].as_str().unwrap();
    wait(&a, &["inbox"], |v| v["jobs"][0]["id"] == ui);
    assert_eq!(
        mcp(&a, "pc_decide", json!({"id":ui,"accept":true}))["isError"],
        true
    );
    get(&a, &["reject", ui]);
    wait(&b, &["job", ui], |v| v["job"]["status"] == "rejected");
    drop(sub);
    wait(&a, &["status"], |s| s["link"]["online"] == false);
    let j = get(&a, &["request", "note", "queued offline"]);
    let q = j["job"]["id"].as_str().unwrap();
    let _sub = start(&b);
    let inbox = wait(&b, &["inbox"], |v| v["jobs"][0]["id"] == q);
    assert_eq!(inbox["jobs"].as_array().unwrap().len(), 1);
    assert_eq!(get(&b, &["job", id])["job"]["result"], "ok");
    get(&a, &["cancel", q]);
    wait(&b, &["job", q], |v| v["job"]["status"] == "cancelled");
    wait(&a, &["status"], |v| v["unsent"] == 0);
}
