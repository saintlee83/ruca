//! Keep the scan and Ctrl-C on the same authenticated socket. A dropped
//! transport ends this subscription and never silently starts another scan.
use crate::{Connection, Offer, Query, check_reply, send_rpc, terminal_follow::Route, text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;

const WAIT: Duration = Duration::from_secs(15);
const FRAME_LIMIT: usize = 512 * 1024;

pub async fn stream(
    offer: Offer,
    route: Route<'_>,
    scan_id: Option<String>,
    mut emit: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    ensure!(
        offer.paired_device_id.is_none(),
        "Storage analysis requires a runtime pairing"
    );
    let key = scan_id.unwrap_or_else(|| Uuid::new_v4().to_string());
    ensure!(
        !key.is_empty() && key.encode_utf16().count() <= 256,
        "Choose a scan ID of at most 256 UTF-16 units"
    );
    match route {
        Route::Direct => {
            receive(
                timeout(WAIT, Connection::open(offer, true)).await??,
                &key,
                &mut emit,
            )
            .await
        }
        Route::Ssh(alias) => {
            receive(
                timeout(WAIT, crate::ssh::connect(alias, offer)).await??,
                &key,
                &mut emit,
            )
            .await
        }
        Route::Wsl(name) => {
            receive(
                timeout(WAIT, crate::wsl::connect(name, offer)).await??,
                &key,
                &mut emit,
            )
            .await
        }
    }
}

#[derive(Default)]
struct Progress {
    total: Option<u64>,
    measured: HashSet<String>,
}

impl Progress {
    fn accept(&mut self, key: &str, frame: &Value) -> Result<bool> {
        ensure!(
            serde_json::to_vec(frame)?.len() <= FRAME_LIMIT,
            "Storage scan frame exceeded its limit"
        );
        match frame["kind"].as_str() {
            Some("progress") => {
                let p = &frame["progress"];
                let count = p["scannedWorktreeCount"]
                    .as_u64()
                    .context("Missing worktree count")?;
                let total = p["totalWorktreeCount"]
                    .as_u64()
                    .context("Missing worktree total")?;
                ensure!(
                    p["scanId"] == key
                        && count <= total
                        && total <= 32
                        && self.total.is_none_or(|previous| previous == total),
                    "The storage scan changed"
                );
                self.total = Some(total);
                if let Some(items) = p.get("completedMeasurements") {
                    for item in items.as_array().context("Invalid workspace measurements")? {
                        let id = item["worktreeId"]
                            .as_str()
                            .filter(|s| !s.is_empty() && s.len() <= 4096)
                            .context("Missing worktree ID")?;
                        ensure!(
                            item["sizeBytes"].is_u64()
                                && item["status"].is_string()
                                && self.measured.len() < total as usize
                                && self.measured.insert(id.to_owned()),
                            "Invalid or repeated workspace measurement"
                        );
                    }
                }
                ensure!(
                    self.measured.len() as u64 == count,
                    "Missing workspace measurement"
                );
                Ok(false)
            }
            Some("result")
                if frame["result"]["ok"] == false && frame["result"]["cancelled"] == true =>
            {
                Ok(true)
            }
            Some("result") => {
                let result = &frame["result"];
                let analysis = &result["analysis"];
                let rows = analysis["worktrees"]
                    .as_array()
                    .context("Missing analysis rows")?;
                ensure!(
                    result["ok"] == true
                        && analysis["worktreeCount"] == rows.len()
                        && self.total == Some(rows.len() as u64)
                        && rows.len() == self.measured.len()
                        && rows.iter().all(|row| row["worktreeId"]
                            .as_str()
                            .is_some_and(|id| self.measured.remove(id))),
                    "Incomplete final storage analysis"
                );
                Ok(true)
            }
            Some("result-ready") => {
                ensure!(
                    self.total == Some(self.measured.len() as u64)
                        && frame["analysisId"]
                            .as_str()
                            .is_some_and(|id| Uuid::parse_str(id).is_ok()),
                    "Invalid storage analysis page ID or unfinished scan"
                );
                Ok(true)
            }
            _ => bail!("Unexpected storage scan event"),
        }
    }
}

async fn receive<S: AsyncRead + AsyncWrite + Unpin>(
    mut connection: Connection<S>,
    key: &str,
    emit: &mut impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    let status = timeout(WAIT, connection.call(Query::Status.method(), None)).await??;
    ensure!(
        status["result"]["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|c| c == super::STREAM)),
        "The host does not share storage scan progress"
    );
    let scan = Uuid::new_v4().to_string();
    let cancel = Uuid::new_v4().to_string();
    send_rpc(
        &mut connection,
        &scan,
        "workspaceSpace.analyzeStream",
        json!({"scanId":key}),
    )
    .await?;
    let mut deadline = Instant::now() + Duration::from_secs(90);
    let signal = tokio::signal::ctrl_c();
    tokio::pin!(signal);
    let (mut cancelling, mut acknowledged, mut done) = (false, false, false);
    let mut progress = Progress::default();
    loop {
        let encrypted = tokio::select! {
            frame=timeout_at(deadline,text(&mut connection.socket))=>frame??,
            stopped=&mut signal, if !cancelling && !done=>{
                stopped?;
                send_rpc(&mut connection,&cancel,"workspaceSpace.cancel",json!({"scanId":key})).await?;
                cancelling=true;
                deadline=Instant::now()+WAIT;
                continue;
            }
        };
        let mut reply: Value = serde_json::from_str(&connection.channel.open_text(&encrypted)?)?;
        if reply["_keepalive"] == true {
            continue;
        }
        if cancelling && reply["id"] == cancel {
            check_reply(&reply, &cancel).map_err(anyhow::Error::msg)?;
            ensure!(
                !acknowledged && reply["ok"] == true && reply["result"]["cancelled"].is_boolean(),
                "Storage scan cancellation failed"
            );
            acknowledged = true;
        } else {
            check_reply(&reply, &scan).map_err(anyhow::Error::msg)?;
            ensure!(
                reply["ok"] == true,
                "Storage scan failed ({})",
                reply["error"]["code"].as_str().unwrap_or("scan_failed")
            );
            ensure!(
                !done && reply["streaming"] == true,
                "Expected a storage scan frame"
            );
            let event = reply["result"].take();
            done = progress.accept(key, &event)?;
            emit(event)?;
        }
        if done && (!cancelling || acknowledged) {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[derive(Parser)]
    struct Args {
        #[command(subcommand)]
        operation: crate::workspace_space::Cli,
    }
    #[test]
    fn cli_keeps_one_shot_requests_separate_from_the_stream_reader() {
        use crate::workspace_space::{Cli, Command};
        assert!(
            matches!(Args::try_parse_from(["space","stream","--scan-id","test"]).unwrap().operation,
            Cli::Stream{scan_id:Some(id)} if id=="test")
        );
        assert!(matches!(
            Args::try_parse_from(["space", "analyze"])
                .unwrap()
                .operation,
            Cli::Unary(Command::Analyze { .. })
        ));
        assert!(Args::try_parse_from(["space", "stream", "--worktree", "private"]).is_err());
    }
    #[test]
    fn progress_requires_the_same_scan_and_exactly_one_measurement_per_worktree() {
        let update = json!({"kind":"progress","progress":{"scanId":"one","scannedWorktreeCount":1,"totalWorktreeCount":1,
            "completedMeasurements":[{"worktreeId":"a","status":"ok","sizeBytes":12}]}});
        let done = json!({"kind":"result","result":{"ok":true,"analysis":{"worktreeCount":1,"worktrees":[{"worktreeId":"a"}]}}});
        let mut state = Progress::default();
        assert!(state.accept("different", &update).is_err());
        assert!(state.accept("one", &done).is_err());
        assert!(!state.accept("one", &update).unwrap());
        assert!(state.accept("one", &update).is_err());
        assert!(state.accept("one", &done).unwrap());
        assert!(
            Progress::default()
                .accept(
                    "one",
                    &json!({"kind":"result","result":{"ok":false,"cancelled":true}})
                )
                .unwrap()
        );
        assert!(
            Progress::default()
                .accept(
                    "one",
                    &json!({"kind":"result-ready","analysisId":"invalid"})
                )
                .is_err()
        );
    }
}
