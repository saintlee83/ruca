//! Submit chunks and commit on the same authenticated runtime connection.
pub mod folder;
pub mod resume;
mod staged;
mod stream;
use super::{Connection, Offer, Query, terminal_follow::Route};
use anyhow::{Context as _, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::digest::{Context, SHA256};
use ruca_transport::catalog::{
    CHAT_UPLOAD, CHAT_UPLOAD_CHUNK, CHAT_UPLOAD_MAX, UPLOAD_CHUNK_BYTES, UPLOAD_INLINE,
    UPLOAD_MAX_BYTES, UPLOAD_NEW,
};
use serde_json::{Value, json};
use staged::Protocol;
use std::{
    fs::File,
    io::{Read, Seek},
    path::Path,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    time::timeout,
};

const WAIT: Duration = Duration::from_secs(30);

enum Destination<'a> {
    File {
        worktree: &'a str,
        path: &'a str,
        precondition: Option<Value>,
    },
    Chat {
        chat: uuid::Uuid,
        name: &'a str,
    },
}

pub async fn create(
    offer: Offer,
    route: Route<'_>,
    worktree: &str,
    path: &str,
    input: &Path,
    expected: Option<&str>,
) -> Result<Value> {
    upload(
        offer,
        route,
        Destination::File {
            worktree,
            path,
            precondition: None,
        },
        input,
        expected,
    )
    .await
}

pub async fn save(
    offer: Offer,
    route: Route<'_>,
    worktree: &str,
    path: &str,
    input: &Path,
    signature: &str,
    allow_missing: bool,
) -> Result<Value> {
    ensure!(
        !signature.is_empty() && signature.len() <= 64,
        "Supply a disk signature from the original file"
    );
    let precondition = Some(
        json!({"expectedSignature":signature,"allowMissing":allow_missing,"requireLosslessUtf8":true}),
    );
    upload(
        offer,
        route,
        Destination::File {
            worktree,
            path,
            precondition,
        },
        input,
        None,
    )
    .await
}

pub async fn attach(
    offer: Offer,
    route: Route<'_>,
    chat: uuid::Uuid,
    input: &Path,
    expected: Option<&str>,
) -> Result<Value> {
    let name = input
        .file_name()
        .and_then(|v| v.to_str())
        .context("Choose a file with a UTF-8 name")?;
    upload(
        offer,
        route,
        Destination::Chat { chat, name },
        input,
        expected,
    )
    .await
}

async fn upload(
    offer: Offer,
    route: Route<'_>,
    destination: Destination<'_>,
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
                destination,
                file,
                expected,
            )
            .await
        }
        Route::Ssh(alias) => {
            send(
                timeout(WAIT, super::ssh::connect(alias, offer)).await??,
                destination,
                file,
                expected,
            )
            .await
        }
        Route::Wsl(distro) => {
            send(
                timeout(WAIT, super::wsl::connect(distro, offer)).await??,
                destination,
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
    destination: Destination<'_>,
    mut file: File,
    expected: Option<&str>,
) -> Result<Value> {
    let before = file.metadata()?;
    let size = before.len();
    let (capability, limit, mut begin_method, mut begin_params, id_key, label) = match &destination
    {
        Destination::File {
            worktree,
            path,
            precondition,
        } => {
            let mut p = json!({"worktree":worktree,"relativePath":path,"totalBytes":size});
            let capability = if precondition.is_some() {
                ruca_transport::catalog::STAGED_TEXT
            } else {
                p["createOnly"] = true.into();
                UPLOAD_NEW
            };
            (
                capability,
                UPLOAD_MAX_BYTES,
                "files.saveBegin",
                p,
                "saveId",
                *path,
            )
        }
        Destination::Chat { chat, name } => (
            CHAT_UPLOAD,
            CHAT_UPLOAD_MAX,
            "agentSessionAttachment.uploadStart",
            json!({"sessionId":chat,"name":name,"byteLength":size}),
            "uploadId",
            *name,
        ),
    };
    ensure!(
        before.is_file() && size <= limit,
        "Input must be a regular file of at most {limit} bytes"
    );
    let checked = if matches!(
        &destination,
        Destination::File {
            precondition: Some(_),
            ..
        }
    ) {
        let mut hash = Context::new(&SHA256);
        ruca_transport::text_file::read(&file, limit, |s| hash.update(s.as_bytes()))?;
        file.rewind()?;
        Some(
            hash.finish()
                .as_ref()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>(),
        )
    } else {
        None
    };
    let status = accepted(timeout(WAIT, conn.request(Query::Status.into())).await??)?;
    let protocol = Protocol::select(&status, capability, size).with_context(|| {
        format!("Host did not advertise the required upload capability {capability}")
    })?;
    if protocol.staged() {
        begin_method = "files.uploadBegin";
        begin_params
            .as_object_mut()
            .expect("file upload parameters")
            .remove("createOnly");
        begin_params["expectedExecutionHostId"] = "local".into();
    }
    if protocol == Protocol::Inline {
        let mut bytes = vec![0u8; size as usize];
        file.read_exact(&mut bytes)?;
        ensure!(
            file.read(&mut [0])? == 0 && file.metadata()?.modified()? == before.modified()?,
            "Input changed during upload"
        );
        let digest: String = ring::digest::digest(&SHA256, &bytes)
            .as_ref()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        ensure!(
            expected.is_none_or(|hash| hash == digest),
            "Input did not match the requested SHA-256"
        );
        let params = json!({"worktree":begin_params["worktree"],"relativePath":label,"createOnly":true,
            "contentBase64":STANDARD.encode(bytes),"expectedSha256":digest});
        let uncertain =
            format!("Check {label:?} for {size} bytes and SHA-256 {digest} before retrying");
        let reply = timeout(WAIT, conn.call("files.writeBase64", Some(params)))
            .await
            .with_context(|| uncertain.clone())?
            .with_context(|| uncertain.clone())?;
        let receipt = accepted(reply.clone()).with_context(|| uncertain.clone())?;
        ensure!(
            receipt["ok"] == true && receipt["bytesWritten"] == size && receipt["sha256"] == digest,
            "{uncertain}"
        );
        return Ok(reply);
    }
    let started = timeout(WAIT, conn.call(begin_method, Some(begin_params))).await??;
    let runtime = started["_meta"]["runtimeId"].as_str().map(str::to_owned);
    let begin = accepted(started)?;
    let id = begin[id_key]
        .as_str()
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
        .context("Invalid upload ID")?;
    let data = if capability == CHAT_UPLOAD && stream::supported(&status) {
        stream::send(
            &mut conn,
            id,
            &mut file,
            &before,
            expected,
            runtime
                .as_deref()
                .context("Missing attachment runtime ID")?,
        )
        .await
    } else {
        send_chunks(
            &mut conn,
            &destination,
            id,
            &mut file,
            &before,
            checked.as_deref().or(expected),
            protocol,
        )
        .await
    };
    let digest = match data {
        Ok(s) => s,
        Err(e) => {
            let abort = match destination {
                Destination::File { .. } => "files.saveAbort",
                Destination::Chat { .. } => "agentSessionAttachment.uploadAbort",
            };
            let _ = timeout(WAIT, conn.call(abort, Some(json!({ (id_key):id })))).await;
            return Err(e);
        }
    };
    let uncertain = format!(
        "Commit receipt unavailable for {label:?} (ID {id}). Before retrying, check for {size} bytes with SHA-256 {digest}"
    );
    let mut commit = json!({(id_key):id});
    if protocol != Protocol::Staged {
        commit["expectedSha256"] = json!(digest);
    }
    if let Destination::File {
        precondition: Some(pre),
        ..
    } = &destination
    {
        commit["diskPrecondition"] = pre.clone();
    }
    let reply = timeout(
        WAIT,
        conn.call(
            match destination {
                Destination::File { .. } if protocol.staged() => "files.uploadCommit",
                Destination::File { .. } => "files.saveCommit",
                Destination::Chat { .. } => "agentSessionAttachment.uploadCommit",
            },
            Some(commit),
        ),
    )
    .await
    .with_context(|| uncertain.clone())?
    .with_context(|| uncertain.clone())?;
    if matches!(
        reply["error"]["code"].as_str(),
        Some("file_unavailable" | "permission_denied" | "upload_location_changed")
    ) {
        anyhow::bail!(
            "{}: {}. Check {label:?} (ID {id}) for {size} bytes and SHA-256 {digest} before retrying",
            reply["error"]["code"],
            reply["error"]["message"]
        );
    }
    let result = accepted(reply.clone())?;
    if protocol.staged() {
        ensure!(protocol.commit_ok(&result, size, &digest), "{uncertain}");
        return Ok(reply);
    }
    if matches!(
        &destination,
        Destination::File {
            precondition: Some(_),
            ..
        }
    ) {
        ensure!(
            result["ok"] == true || result["ok"] == false && result["diskConflict"].is_string(),
            "{uncertain}"
        );
        return Ok(reply);
    }
    let valid = match &destination {
        Destination::File { .. } => {
            result["ok"] == true && result["bytesWritten"].as_u64() == Some(size)
        }
        Destination::Chat { chat, name } => {
            result["byteLength"].as_u64() == Some(size)
                && result["name"] == *name
                && result["attachmentId"] == id.to_string()
                && result["path"]
                    == format!("ruca-attachment:/agent-session-attachments/{chat}/{id}/{name}")
        }
    };
    ensure!(valid && result["sha256"] == digest, "{uncertain}");
    Ok(reply)
}

async fn send_chunks<S: AsyncRead + AsyncWrite + Unpin>(
    conn: &mut Connection<S>,
    destination: &Destination<'_>,
    id: uuid::Uuid,
    file: &mut File,
    before: &std::fs::Metadata,
    expected: Option<&str>,
    protocol: Protocol,
) -> Result<String> {
    let mut hash = Context::new(&SHA256);
    let mut offset = 0;
    let (method, id_key, count_key, chunk_size) = match destination {
        Destination::File { .. } => (
            "files.saveChunk",
            "saveId",
            "bytesReceived",
            UPLOAD_CHUNK_BYTES,
        ),
        Destination::Chat { .. } => (
            "agentSessionAttachment.uploadAppend",
            "uploadId",
            "receivedBytes",
            CHAT_UPLOAD_CHUNK,
        ),
    };
    let mut buffer = vec![0; chunk_size];
    while offset < before.len() {
        let count = (before.len() - offset).min(buffer.len() as u64) as usize;
        let chunk = &mut buffer[..count];
        file.read_exact(chunk)?;
        let params =
            json!({(id_key): id, "offset": offset, "contentBase64": STANDARD.encode(&*chunk)});
        let reply = accepted(timeout(WAIT, conn.call(method, Some(params))).await??)?;
        hash.update(chunk);
        offset += count as u64;
        if protocol.staged() {
            ensure!(
                protocol.chunk_ok(&reply, offset),
                "Unexpected accepted byte count"
            );
            continue;
        }
        ensure!(
            reply[count_key].as_u64() == Some(offset)
                || matches!(
                    destination,
                    Destination::File {
                        precondition: Some(_),
                        ..
                    }
                ) && reply.get(count_key).is_none()
                    && reply["ok"] == true,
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
        "Input changed or did not match the requested SHA-256"
    );
    Ok(digest)
}
