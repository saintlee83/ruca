#![cfg(windows)]

use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{Ipv4Addr, Ipv6Addr, TcpListener},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
fn serve_fixture() {
    let Some(path) = std::env::var_os("RUCA_TEST_PORT_FILE").map(PathBuf::from) else {
        return;
    };
    let mut listeners = vec![TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap()];
    if let Ok(l) = TcpListener::bind((Ipv6Addr::LOCALHOST, 0)) {
        listeners.push(l);
    }
    for l in &listeners {
        l.set_nonblocking(true).unwrap();
    }
    let addresses: Vec<_> = listeners.iter().map(|l| l.local_addr().unwrap()).collect();
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, serde_json::to_vec(&addresses).unwrap()).unwrap();
    fs::rename(tmp, &path).unwrap();
    let until = Instant::now() + Duration::from_secs(75);
    while !path.with_extension("stop").exists() && Instant::now() < until {
        for l in &listeners {
            if let Ok((mut socket, _)) = l.accept() {
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(6)))
                    .unwrap();
                let mut request = BufReader::new(&socket);
                let mut line = String::new();
                if request.read_line(&mut line).is_ok() && line == "HEAD / HTTP/1.1\r\n" {
                    let mut complete = false;
                    for _ in 0..8 {
                        let mut header = String::new();
                        if request.read_line(&mut header).unwrap_or(0) == 0 {
                            break;
                        }
                        if header == "\r\n" {
                            complete = true;
                            break;
                        }
                    }
                    if complete {
                        fs::write(path.with_extension("request"), line).unwrap();
                        socket.write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                        socket.shutdown(std::net::Shutdown::Write).unwrap();
                    }
                }
            }
        }
        thread::sleep(Duration::from_millis(12));
    }
}

struct Server(Child, PathBuf, Vec<std::net::SocketAddr>);
impl Server {
    fn start(cwd: &Path, ready: PathBuf) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "serve_fixture", "--nocapture"])
            .current_dir(cwd)
            .env("RUCA_TEST_PORT_FILE", &ready)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(12);
        while !ready.exists() {
            assert!(
                child.try_wait().unwrap().is_none() && Instant::now() < until,
                "fixture startup"
            );
            thread::sleep(Duration::from_millis(40));
        }
        let endpoints = serde_json::from_slice(&fs::read(&ready).unwrap()).unwrap();
        Self(child, ready, endpoints)
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::write(self.1.with_extension("stop"), b"");
        let _ = self.0.wait();
    }
}

#[test]
fn owner_worktree_list_and_verified_loopback_check() {
    let tmp = tempfile::tempdir().unwrap();
    // TEMP can use an 8.3 alias on Windows runners. Launch the fixtures with
    // the same canonical path the workspace catalog and assertions use.
    let root = ruca_workspace::canonical_path(tmp.path()).unwrap();
    let cli = PathBuf::from(env!("CARGO_BIN_EXE_ruca"));
    // Cross-built tests and the CLI can also be staged side by side on the Windows runner.
    let cli = if cli.is_absolute() {
        cli
    } else {
        std::env::current_exe().unwrap().with_file_name("ruca.exe")
    };
    let run = |args: &[&str]| {
        Command::new(&cli)
            .current_dir(&root)
            .env("RUCA_HOME", root.join("profile"))
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let ok = |args: &[&str]| {
        let out = run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["result"].clone()
    };
    let sub = root.join("app").join("sub dir");
    let nested = root.join("app").join("nested");
    let other = root.join("app-extra");
    for p in [&sub, &nested, &other] {
        fs::create_dir_all(p).unwrap();
    }
    for p in ["app", "app/nested", "app-extra"] {
        ok(&["repo", "add", "--kind", "folder", "--path", p]);
    }
    let local = Server::start(&sub, root.join("local"));
    let outside = Server::start(&other, root.join("foreign"));
    let inner = Server::start(&nested, root.join("nested"));
    let list = ok(&["ports", "list", "--worktree", "app"]);
    let list = list["listeners"].as_array().unwrap();
    for addr in &local.2 {
        assert!(
            list.iter().any(|r| r["pid"] == local.0.id()
                && r["port"] == addr.port()
                && r["address"] == addr.ip().to_string()
                && Path::new(r["cwd"].as_str().unwrap()) == sub),
            "{list:?}"
        );
        eprintln!("Checking {:?} for fixture PID {}", addr, local.0.id());
        assert_eq!(
            ok(&[
                "ports",
                "check",
                "--worktree",
                "app",
                "--pid",
                &local.0.id().to_string(),
                "--port",
                &addr.port().to_string()
            ])["http"]["status"],
            204
        );
    }
    for server in [&outside, &inner] {
        assert!(list.iter().all(|r| r["pid"] != server.0.id()));
        assert!(
            !run(&[
                "ports",
                "check",
                "--worktree",
                "app",
                "--pid",
                &server.0.id().to_string(),
                "--port",
                &server.2[0].port().to_string()
            ])
            .status
            .success()
        );
        assert!(!server.1.with_extension("request").exists());
    }
    assert!(
        !run(&[
            "ports",
            "check",
            "--worktree",
            "app",
            "--pid",
            &local.0.id().to_string(),
            "--port",
            &outside.2[0].port().to_string()
        ])
        .status
        .success()
    );
    assert!(local.1.with_extension("request").exists());
    eprintln!(
        "Verified {} real loopback listener(s), PID {} and 204 HEAD, foreign/nested worktrees and mismatched PID/port denied.",
        local.2.len(),
        local.0.id()
    );
}
