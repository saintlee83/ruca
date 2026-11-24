//! Submit every chunk and its final digest on the same authenticated runtime connection.
use super::{Connection, Offer, Query, terminal_follow::Route};
use anyhow::{Context as _, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use orca_transport::catalog::{UPLOAD_CHUNK_BYTES, UPLOAD_MAX_BYTES, UPLOAD_NEW};
use ring::digest::{Context, SHA256};
use serde_json::{Value, json};
use std::{fs::File, io::Read, path::Path, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(30);

pub async fn create(
    offer: Offer,
    route: Route<'_>,
    worktree: &str,
    path: &str,
    input: &Path,
    expected: Option<&str>,
) -> Result<Value> {
    if let Some(hash) = expected {
        ensure!(
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "Supply a lowercase hexadecimal SHA-256"
        );
    }
    ensure!(input.metadata()?.is_file(), "Input must be a regular file");
    let file = File::open(input)?;
    match route {
        Route::Direct => {
            send(
                timeout(WAIT, Connection::open(offer, true)).await??,
                worktree,
                path,
                file,
                expected,
            )
            .await
        }
        Route::Ssh(alias) => {
            send(
                timeout(WAIT, super::ssh::connect(alias, offer)).await??,
                worktree,
                path,
                file,
                expected,
            )
            .await
        }
        Route::Wsl(distro) => {
            send(
                timeout(WAIT, super::wsl::connect(distro, offer)).await??,
                worktree,
                path,
                file,
                expected,
            )
            .await
        }
    }
}

fn accepted(reply: Value) -> Result<Value> {
    ensure!(
        reply["ok"] == true,
        "{}: {}",
        reply["error"]["code"].as_str().unwrap_or("RPC error"),
        reply["error"]["message"]
            .as_str()
            .unwrap_or("Upload failed")
    );
    Ok(reply["result"].clone())
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    mut conn: Connection<S>,
    worktree: &str,
    path: &str,
    mut file: File,
    expected: Option<&str>,
) -> Result<Value> {
    let before = file.metadata()?;
    ensure!(
        before.is_file() && before.len() <= UPLOAD_MAX_BYTES,
        "Input must be a regular file of at most 50 MiB"
    );
    let size = before.len();
    let status = accepted(timeout(WAIT, conn.request(Query::Status.into())).await??)?;
    ensure!(
        status["capabilities"]
            .as_array()
            .is_some_and(|caps| caps.iter().any(|c| c == UPLOAD_NEW)),
        "Host did not advertise create-only binary uploads; request an --upload-files grant"
    );
    let begin = accepted(
        timeout(
            WAIT,
            conn.call(
                "files.saveBegin",
                Some(json!({"worktree":worktree,"relativePath":path,"totalBytes":size})),
            ),
        )
        .await??,
    )?;
    let id = begin["saveId"]
        .as_str()
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
        .context("Invalid upload ID")?;
    let data = send_chunks(&mut conn, id, &mut file, &before, expected).await;
    let digest = match data {
        Ok(s) => s,
        Err(e) => {
            let _ = timeout(
                WAIT,
                conn.call("files.saveAbort", Some(json!({"saveId":id}))),
            )
            .await;
            return Err(e);
        }
    };
    let uncertain = format!(
        "Commit receipt unavailable for {path:?}. Before retrying, check for {size} bytes with SHA-256 {digest}"
    );
    let reply = timeout(
        WAIT,
        conn.call(
            "files.saveCommit",
            Some(json!({"saveId":id,"expectedSha256":digest})),
        ),
    )
    .await
    .with_context(|| uncertain.clone())?
    .with_context(|| uncertain.clone())?;
    if matches!(
        reply["error"]["code"].as_str(),
        Some("file_unavailable" | "permission_denied")
    ) {
        anyhow::bail!(
            "{}: {}. Check {path:?} for {size} bytes and SHA-256 {digest} before retrying",
            reply["error"]["code"],
            reply["error"]["message"]
        );
    }
    let result = accepted(reply.clone())?;
    ensure!(
        result["ok"] == true
            && result["bytesWritten"].as_u64() == Some(size)
            && result["sha256"] == digest,
        "{uncertain}"
    );
    Ok(reply)
}

async fn send_chunks<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Connection<S>,
    id: uuid::Uuid,
    file: &mut File,
    before: &std::fs::Metadata,
    expected: Option<&str>,
) -> Result<String> {
    let mut hash = Context::new(&SHA256);
    let mut offset = 0;
    let mut buffer = vec![0; UPLOAD_CHUNK_BYTES];
    while offset < before.len() {
        let count = (before.len() - offset).min(buffer.len() as u64) as usize;
        let chunk = &mut buffer[..count];
        file.read_exact(chunk)?;
        let params =
            json!({"saveId": id, "offset": offset, "contentBase64": STANDARD.encode(&*chunk)});
        let reply = accepted(timeout(WAIT, conn.call("files.saveChunk", Some(params))).await??)?;
        hash.update(chunk);
        offset += count as u64;
        ensure!(
            reply["bytesReceived"].as_u64() == Some(offset),
            "Unexpected accepted byte count"
        );
    }
    ensure!(
        file.read(&mut buffer[..1])? == 0 && file.metadata()?.modified()? == before.modified()?,
        "Input changed during upload"
    );
    let digest: String = hash
        .finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    ensure!(
        expected.is_none_or(|value| value == digest),
        "Input did not match --sha256"
    );
    Ok(digest)
}
