use super::{peer::Peer, *};
use ruca_transport::offer::ParsedOffer;
use serde_json::json;
use std::{
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    path::PathBuf,
};

#[test]
fn port_page_server_fixture() {
    let Some(area) = std::env::var_os("RUCA_TEST_PAGE_SERVER").map(PathBuf::from) else {
        return;
    };
    let sockets = [
        TcpListener::bind(("127.0.0.1", 0)).unwrap(),
        TcpListener::bind(("::1", 0)).unwrap(),
    ];
    fs::write(
        area.join("ports"),
        serde_json::to_vec(
            &sockets
                .iter()
                .map(|s| s.local_addr().unwrap().port())
                .collect::<Vec<_>>(),
        )
        .unwrap(),
    )
    .unwrap();
    for listener in sockets {
        let area = area.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let mut conn = conn.unwrap();
                let area = area.clone();
                std::thread::spawn(move || {
                    conn.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
                    let mut first = String::new();
                    if BufReader::new(&conn)
                        .read_line(&mut first)
                        .ok()
                        .unwrap_or(0)
                        == 0
                    {
                        return;
                    }
                    let path = first.split_whitespace().nth(1).unwrap_or("");
                    let mut log = fs::OpenOptions::new()
                        .append(true)
                        .create(true)
                        .open(area.join("seen"))
                        .unwrap();
                    writeln!(log, "{path}").unwrap();
                    let mode = fs::read_to_string(area.join("mode")).unwrap_or_default();
                    let (status, headers, body) = match (path, mode.as_str()) {
                        ("/", "redirect") => ("302 Found", "Location: /help", ""),
                        ("/", "private") => ("302 Found", "Location: /internal?token=hidden", ""),
                        ("/", "foreign") => ("302 Found", "Location: http://127.0.0.1:1/", ""),
                        ("/", "text") => (
                            "200 OK",
                            "Content-Type: text/plain",
                            "<title>not html</title>",
                        ),
                        ("/", "hang") => {
                            std::thread::sleep(Duration::from_secs(3));
                            return;
                        }
                        ("/", "") | ("/help", _) => (
                            "200 OK",
                            "Content-Type: text/html; charset=utf-8",
                            "<title> 개발  &amp;  Test </title><link rel=icon href='/internal'>",
                        ),
                        _ => ("403 Denied", "Content-Type: text/plain", "sensitive"),
                    };
                    let _ = write!(
                        conn,
                        "HTTP/1.1 {status}\r\n{headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                });
            }
        });
    }
    std::thread::sleep(Duration::from_secs(60));
}

#[tokio::test]
async fn port_page_grant_binds_process_and_routes_before_get() -> Result<()> {
    #[cfg(unix)]
    if Command::new("lsof").arg("-v").output().is_err() {
        return Ok(());
    }
    let tmp = tempdir()?;
    let base = ruca_workspace::canonical_path(tmp.path())?;
    let home = base.join("profile");
    let work = base.join("root");
    let control = base.join("server");
    for d in [&home, &work, &control] {
        fs::create_dir(d)?;
    }
    let store = Store::new(home.clone());
    store.add_as(&work, ProjectKind::Folder)?;
    let mut server = Host(
        Command::new(std::env::current_exe()?)
            .args(["--exact", "port_page::port_page_server_fixture"])
            .env("RUCA_TEST_PAGE_SERVER", &control)
            .current_dir(&work)
            .stdout(Stdio::null())
            .spawn()?,
    );
    let until = Instant::now() + Duration::from_secs(6);
    while !control.join("ports").is_file() {
        anyhow::ensure!(server.0.try_wait()?.is_none() && Instant::now() < until);
        std::thread::sleep(Duration::from_millis(20));
    }
    let ports: Vec<u16> = serde_json::from_slice(&fs::read(control.join("ports"))?)?;
    let r = home.join("runtime");
    let m = home.join("phone");
    let method = "workspacePorts.probePage";
    let p = |host: &str, port| json!({"host":host,"port":port,"protocol":"http"});
    let scan = start(
        &home,
        "127.0.0.1:0",
        &r,
        None,
        false,
        &[("--share-ports", &work)],
    )?;
    assert_eq!(
        Peer::open(&r)
            .await?
            .call(method, p("127.0.0.1", ports[0]))
            .await?["error"]["code"],
        "permission_denied"
    );
    drop(scan);
    fs::remove_file(&r)?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_ruca-host"));
    for (host, port, path) in [
        ("127.0.0.1", ports[0], "/"),
        ("127.0.0.1", ports[0], "/help"),
        ("[::1]", ports[1], "/"),
    ] {
        cmd.arg("--probe-port-page").arg(&work).args([
            server.0.id().to_string(),
            format!("http://{host}:{port}{path}"),
        ]);
    }
    let _host = start_command(cmd, &home, "127.0.0.1:0", &r, Some(&m), &[])?;
    let mut runtime = Peer::open(&r).await?;
    let mut mobile =
        Peer::authenticate(ParsedOffer::read_for(fs::File::open(m)?, "mobile")?, false).await?;
    assert_eq!(
        mobile.call(method, p("127.0.0.1", ports[0])).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(
        runtime
            .call("workspacePorts.scanHost", json!({"worktree":work}))
            .await?["error"]["code"],
        "permission_denied"
    );
    for args in [p("127.0.0.1", ports[0]), p("::1", ports[1])] {
        let out = runtime.call(method, args).await?;
        assert_eq!(
            out["result"],
            json!({"kind":"page","title":"개발 & Test","faviconDataUrl":null}),
            "{out}"
        );
    }
    fs::write(control.join("mode"), "redirect")?;
    assert_eq!(
        runtime.call(method, p("127.0.0.1", ports[0])).await?["result"]["kind"],
        "page"
    );
    assert_eq!(
        runtime.call(method, p("::1", ports[1])).await?["result"]["kind"],
        "not-page"
    );
    for mode in ["private", "foreign", "text", "hang"] {
        fs::write(control.join("mode"), mode)?;
        assert_eq!(
            runtime.call(method, p("127.0.0.1", ports[0])).await?["result"]["kind"],
            "not-page",
            "{mode}"
        );
    }
    let seen = fs::read_to_string(control.join("seen"))?;
    assert!(
        seen.lines().all(|s| matches!(s, "/" | "/help")) && seen.lines().any(|s| s == "/help"),
        "{seen}"
    );
    for args in [p("example.invalid", ports[0]), p("127.0.0.1", 1)] {
        assert_eq!(
            runtime.call(method, args).await?["error"]["code"],
            "permission_denied"
        );
    }
    store.remove(&work)?;
    store.add_as(&work, ProjectKind::Folder)?;
    assert_eq!(
        runtime.call(method, p("127.0.0.1", ports[0])).await?["error"]["code"],
        "permission_denied"
    );
    assert_eq!(fs::read_to_string(control.join("seen"))?, seen);
    Ok(())
}
