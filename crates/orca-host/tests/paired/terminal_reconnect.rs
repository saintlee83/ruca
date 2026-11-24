use super::*;
use orca_remote::terminal_follow::{Route, follow_with_reconnect};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::mpsc,
};

fn wire(path: &Path) -> Result<Value> {
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_slice(&URL_SAFE_NO_PAD.decode(
        text.trim().strip_prefix("ruca://pair?code=").unwrap(),
    )?)?)
}

struct Proxy {
    offer: String,
    disconnect: mpsc::UnboundedSender<()>,
    connections: Arc<AtomicUsize>,
    task: tokio::task::JoinHandle<Result<()>>,
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Proxy {
    async fn start(link: &Path, after_disconnect: &Path) -> Result<Self> {
        let mut original = wire(link)?;
        let address = |wire: &Value| {
            wire["endpoint"]
                .as_str()
                .unwrap()
                .strip_prefix("ws://")
                .unwrap()
                .to_owned()
        };
        let first = address(&original);
        let next = address(&wire(after_disconnect)?);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        original["endpoint"] = format!("ws://{}", listener.local_addr()?).into();
        let (disconnect, mut cuts) = mpsc::unbounded_channel();
        let connections = Arc::new(AtomicUsize::new(0));
        let counter = connections.clone();
        let task = tokio::spawn(async move {
            loop {
                let (mut client, _) = listener.accept().await?;
                let addr = if counter.fetch_add(1, Ordering::SeqCst) == 0 {
                    &first
                } else {
                    &next
                };
                let mut upstream = TcpStream::connect(addr).await?;
                tokio::select! {
                    biased;
                    Some(()) = cuts.recv() => (),
                    _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => (),
                }
            }
        });
        Ok(Self {
            offer: URL_SAFE_NO_PAD.encode(original.to_string()),
            disconnect,
            connections,
            task,
        })
    }

    fn original_offer(&self) -> Result<Offer> {
        Offer::read(self.offer.as_bytes())
    }
}

#[tokio::test]
async fn terminal_follow_recovers_a_snapshot_and_later_live_data_but_stops_on_denial() -> Result<()>
{
    let tmp = tempdir()?;
    let home = tmp.path().join("profile");
    let root = tmp.path().join("work");
    fs::create_dir(&home)?;
    fs::create_dir(&root)?;
    Store::new(home.clone()).add_as(&root, ProjectKind::Folder)?;
    let sessions = orca_sessions::Store::at(&home)?;
    let worker = std::env::current_exe()?;
    let launch = || {
        sessions.start(&root, &["/bin/sh".into(), "-c".into(),
        "stty -echo; echo ready; read -r first; echo between-$first; read -r second; echo live-$second".into()], &worker)
    };
    let wait_for = |pty: &orca_sessions::Session, line: &str| -> Result<()> {
        let end = Instant::now() + Duration::from_secs(6);
        while !String::from_utf8_lossy(&pty.screen()?.bytes).contains(line) {
            anyhow::ensure!(Instant::now() < end, "Timed out waiting for {line}");
            std::thread::sleep(Duration::from_millis(15));
        }
        Ok(())
    };
    let link = home.join("link");
    let _host = start(
        &home,
        "127.0.0.1:0",
        &link,
        None,
        false,
        &[("--share-terminals", &root)],
    )?;
    let proxy = Proxy::start(&link, &link).await?;
    let mut terminal = launch()?;
    wait_for(&terminal, "ready")?;
    let mut snapshots = Vec::new();
    let mut live = String::new();
    let mut end = false;
    tokio::time::timeout(
        Duration::from_secs(10),
        follow_with_reconnect(
            proxy.original_offer()?,
            Route::Direct,
            terminal.id(),
            2,
            |event| {
                match event["type"].as_str() {
                    Some("scrollback") => {
                        snapshots.push(event["reconnectAttempt"].as_u64());
                        if snapshots.len() == 1 {
                            proxy.disconnect.send(())?;
                            terminal.send(b"offline\n")?;
                            wait_for(&terminal, "between-offline")?;
                        } else {
                            assert!(
                                event["lines"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .any(|line| line == "between-offline")
                            );
                            terminal.send(b"after\n")?;
                        }
                    }
                    Some("data") => live.push_str(event["chunk"].as_str().unwrap()),
                    Some("end") => end = true,
                    other => anyhow::bail!("Unknown event {other:?}"),
                }
                Ok(())
            },
        ),
    )
    .await??;
    assert_eq!(snapshots, [None, Some(1)]);
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 2);
    assert!(end && live.matches("live-after").count() == 1);

    let second = launch()?;
    wait_for(&second, "ready")?;
    let proxy = Proxy::start(&link, &link).await?;
    let stopped = follow_with_reconnect(
        proxy.original_offer()?,
        Route::Direct,
        second.id(),
        3,
        |_| Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "consumer closed").into()),
    )
    .await
    .unwrap_err();
    assert_eq!(stopped.to_string(), "consumer closed");
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 1);

    for retries in [0, 1] {
        let proxy = Proxy::start(&link, &link).await?;
        let mut count = 0u8;
        let _lost = tokio::time::timeout(
            Duration::from_secs(8),
            follow_with_reconnect(
                proxy.original_offer()?,
                Route::Direct,
                second.id(),
                retries,
                |event| {
                    assert_eq!(event["type"], "scrollback");
                    assert_eq!(
                        event["reconnectAttempt"].as_u64(),
                        (count > 0).then_some(u64::from(count))
                    );
                    count += 1;
                    proxy.disconnect.send(())?;
                    Ok(())
                },
            ),
        )
        .await?
        .unwrap_err();
        assert_eq!(count, 1 + retries);
        assert_eq!(proxy.connections.load(Ordering::SeqCst), usize::from(count));
    }

    let alternate = tmp.path().join("alternate");
    fs::create_dir(&alternate)?;
    let wrong_link = alternate.join("link");
    let _wrong_host = start(&alternate, "127.0.0.1:0", &wrong_link, None, false, &[])?;
    let proxy = Proxy::start(&link, &wrong_link).await?;
    let wrong_key = tokio::time::timeout(
        Duration::from_secs(8),
        follow_with_reconnect(
            proxy.original_offer()?,
            Route::Direct,
            second.id(),
            3,
            |event| {
                assert_eq!(event["type"], "scrollback");
                assert!(event.get("reconnectAttempt").is_none());
                proxy.disconnect.send(())?;
                Ok(())
            },
        ),
    )
    .await?
    .unwrap_err();
    assert!(
        wrong_key.to_string().contains("pinned desktop"),
        "{wrong_key}"
    );
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 2);

    let proxy = Proxy::start(&link, &link).await?;
    let denied = tokio::time::timeout(
        Duration::from_secs(8),
        follow_with_reconnect(
            proxy.original_offer()?,
            Route::Direct,
            second.id(),
            3,
            |event| {
                assert_eq!(event["type"], "scrollback");
                proxy.disconnect.send(())?;
                fs::rename(&root, tmp.path().join("withdrawn"))?;
                fs::create_dir(&root)?;
                Ok(())
            },
        ),
    )
    .await?
    .unwrap_err();
    second.stop()?;
    assert!(denied.to_string().contains("permission_denied"), "{denied}");
    assert_eq!(proxy.connections.load(Ordering::SeqCst), 2);
    Ok(())
}
