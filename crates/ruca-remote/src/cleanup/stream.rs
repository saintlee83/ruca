//! JSON-lines observations on a dedicated socket. Closing that socket releases
//! just this scan reader, including on Ctrl-C.
use crate::{Connection, Offer, Query, check_reply, send_rpc, terminal_follow::Route, text};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::{Instant, timeout, timeout_at},
};
use uuid::Uuid;

pub async fn stream(
    offer: Offer,
    route: Route<'_>,
    scan: super::Scan,
    scan_id: Option<String>,
    mut emit: impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    ensure!(
        offer.paired_device_id.is_none(),
        "Cleanup scans require runtime pairing"
    );
    let id = scan_id.unwrap_or_else(|| Uuid::new_v4().to_string());
    ensure!(
        !id.is_empty() && id.encode_utf16().count() <= 128,
        "Choose a scan ID of at most 128 UTF-16 units"
    );
    let mut params = scan.params();
    params["scanId"] = json!(id);
    let wait = Duration::from_secs(15);
    match route {
        Route::Direct => {
            receive(
                timeout(wait, Connection::open(offer, true)).await??,
                &id,
                params,
                &mut emit,
            )
            .await
        }
        Route::Ssh(alias) => {
            receive(
                timeout(wait, crate::ssh::connect(alias, offer)).await??,
                &id,
                params,
                &mut emit,
            )
            .await
        }
        Route::Wsl(name) => {
            receive(
                timeout(wait, crate::wsl::connect(name, offer)).await??,
                &id,
                params,
                &mut emit,
            )
            .await
        }
    }
}

#[derive(Default)]
struct Progress {
    scanned_at: Option<u64>,
    total: u64,
    sequence: Vec<String>,
    seen: HashSet<String>,
}

impl Progress {
    fn accept(&mut self, key: &str, event: &Value) -> Result<bool> {
        ensure!(
            serde_json::to_vec(event)?.len() <= 3 * 1024 * 1024,
            "Cleanup scan frame exceeded its limit"
        );
        let (row, done) = match event["kind"].as_str() {
            Some("progress") => (&event["progress"], false),
            Some("result") => (&event["result"], true),
            _ => bail!("Unexpected cleanup scan frame"),
        };
        let stamp = row["scannedAt"]
            .as_u64()
            .context("Missing cleanup scan time")?;
        let items = row["candidates"]
            .as_array()
            .context("Missing cleanup candidates")?;
        ensure!(
            self.scanned_at.is_none_or(|at| at == stamp)
                && row["errors"].is_array()
                && items.len() <= 500,
            "The cleanup scan changed"
        );
        if done {
            ensure!(
                self.scanned_at.is_some()
                    && self.total == items.len() as u64
                    && self.sequence.len() == items.len()
                    && self
                        .sequence
                        .iter()
                        .zip(items)
                        .all(|(id, entry)| entry["worktreeId"] == *id),
                "Incomplete cleanup scan result"
            );
            return Ok(true);
        }
        let total = row["totalWorktreeCount"]
            .as_u64()
            .context("Missing cleanup worktree total")?;
        let count = row["scannedWorktreeCount"]
            .as_u64()
            .context("Missing cleanup worktree count")?;
        ensure!(
            row["scanId"] == key
                && row["candidateMode"] == "append"
                && total >= self.total
                && total <= 500
                && count <= total
                && self.sequence.len() + items.len() == count as usize,
            "Unexpected cleanup scan progress"
        );
        self.total = total;
        self.scanned_at = Some(stamp);
        for entry in items {
            let id = entry["worktreeId"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 4096)
                .context("Missing worktree ID")?;
            ensure!(
                self.seen.insert(id.to_owned()),
                "Repeated cleanup candidate"
            );
            self.sequence.push(id.to_owned());
        }
        Ok(false)
    }
}

async fn receive<S: AsyncRead + AsyncWrite + Unpin>(
    mut connection: Connection<S>,
    scan_id: &str,
    params: Value,
    emit: &mut impl FnMut(Value) -> Result<()>,
) -> Result<()> {
    let status = timeout(
        Duration::from_secs(15),
        connection.call(Query::Status.method(), None),
    )
    .await??;
    ensure!(
        status["result"]["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|v| v == super::SCANS)),
        "Host does not offer streamed cleanup reviews"
    );
    let id = Uuid::new_v4().to_string();
    send_rpc(&mut connection, &id, "workspaceCleanup.scanStream", params).await?;
    let deadline = Instant::now() + Duration::from_secs(90);
    let signal = tokio::signal::ctrl_c();
    tokio::pin!(signal);
    let mut progress = Progress::default();
    loop {
        let encrypted = tokio::select! {
            frame=timeout_at(deadline,text(&mut connection.socket))=>frame??,
            interrupted=&mut signal=>{interrupted?;return Ok(())}
        };
        let mut reply: Value = serde_json::from_str(&connection.channel.open_text(&encrypted)?)?;
        if reply["_keepalive"] == true {
            continue;
        }
        check_reply(&reply, &id).map_err(anyhow::Error::msg)?;
        ensure!(
            reply["ok"] == true,
            "Cleanup scan failed ({})",
            reply["error"]["code"].as_str().unwrap_or("cleanup_error")
        );
        ensure!(reply["streaming"] == true, "Expected a cleanup scan frame");
        let event = reply["result"].take();
        let complete = progress.accept(scan_id, &event)?;
        emit(event)?;
        if complete {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cleanup_reader_requires_one_ordered_append_sequence_and_one_matching_result() {
        let first = json!({"kind":"progress","progress":{"scanId":"selected","scannedAt":4,
            "scannedWorktreeCount":1,"totalWorktreeCount":2,"candidateMode":"append","candidates":[{"worktreeId":"a"}],"errors":[]}});
        let mut second = first.clone();
        second["progress"]["scannedWorktreeCount"] = 2.into();
        second["progress"]["candidates"][0]["worktreeId"] = "b".into();
        let result = json!({"kind":"result","result":{"scannedAt":4,"candidates":[{"worktreeId":"a"},{"worktreeId":"b"}],"errors":[]}});
        let mut reader = Progress::default();
        assert!(reader.accept("wrong", &first).is_err());
        assert!(!reader.accept("selected", &first).unwrap());
        assert!(reader.accept("selected", &first).is_err());
        assert!(reader.accept("selected", &result).is_err());
        assert!(!reader.accept("selected", &second).unwrap());
        assert!(reader.accept("selected", &result).unwrap());
    }
}
