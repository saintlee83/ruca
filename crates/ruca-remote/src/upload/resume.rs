//! Match a private stage to this pairing, destination and exact local content on each invocation.
use super::*;
use ring::hmac;
use ruca_transport::catalog::{BINARY_REPLACE, RESUMABLE_UPLOAD};

fn hex(data: &[u8]) -> String {
    data.iter().map(|n| format!("{n:02x}")).collect()
}
fn prefix(file: &mut File, limit: u64) -> Result<Context> {
    let mut hash = Context::new(&SHA256);
    let mut buf = [0u8; 32 * 1024];
    let mut left = limit;
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        file.read_exact(&mut buf[..n])?;
        hash.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(hash)
}
pub async fn create(
    offer: Offer,
    route: Route<'_>,
    worktree: &str,
    path: &str,
    input: &Path,
    expected: Option<&str>,
    stage_bytes: Option<u64>,
) -> Result<Value> {
    submit(
        offer,
        route,
        worktree,
        path,
        input,
        Options {
            expected,
            stage_bytes,
            replace_sha256: None,
            allow_missing: false,
        },
    )
    .await
}

#[derive(Default)]
pub struct Options<'a> {
    pub expected: Option<&'a str>,
    pub stage_bytes: Option<u64>,
    pub replace_sha256: Option<&'a str>,
    pub allow_missing: bool,
}

pub async fn submit(
    offer: Offer,
    route: Route<'_>,
    worktree: &str,
    path: &str,
    input: &Path,
    options: Options<'_>,
) -> Result<Value> {
    let (stage, file) = prepare(&offer, worktree, path, File::open(input)?, options, None)?;
    match route {
        Route::Direct => {
            stage
                .send(
                    &mut timeout(WAIT, Connection::open(offer, true)).await??,
                    file,
                    false,
                )
                .await
        }
        Route::Ssh(alias) => {
            stage
                .send(
                    &mut timeout(WAIT, super::super::ssh::connect(alias, offer)).await??,
                    file,
                    false,
                )
                .await
        }
        Route::Wsl(distro) => {
            stage
                .send(
                    &mut timeout(WAIT, super::super::wsl::connect(distro, offer)).await??,
                    file,
                    false,
                )
                .await
        }
    }
}
#[derive(Clone, Copy)]
pub(super) struct Binding<'a> {
    pub root: &'a str,
    pub proof: &'a str,
}
impl Binding<'_> {
    pub fn attach(&self, p: &mut Value) {
        p["folderRoot"] = self.root.into();
        p["folderProof"] = self.proof.into();
    }
}
pub(super) fn prepare<'a>(
    offer: &Offer,
    worktree: &'a str,
    path: &'a str,
    mut file: File,
    options: Options<'a>,
    folder: Option<Binding<'a>>,
) -> Result<(Transfer<'a>, File)> {
    let Options {
        expected,
        stage_bytes,
        replace_sha256,
        allow_missing,
    } = options;
    ensure!(
        replace_sha256.is_none_or(|s| s.len() == 64
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
        "Supply a lowercase SHA-256 of the original destination"
    );
    ensure!(
        !allow_missing || replace_sha256.is_some(),
        "Restoring a missing destination requires its expected SHA-256"
    );
    let m = file.metadata()?;
    let size = m.len();
    ensure!(
        m.is_file() && size <= UPLOAD_MAX_BYTES,
        "Choose a regular file of at most {UPLOAD_MAX_BYTES} bytes"
    );
    let sha = hex(prefix(&mut file, size)?.finish().as_ref());
    ensure!(
        file.read(&mut [0; 1])? == 0 && file.metadata()?.modified()? == m.modified()?,
        "Local input changed while computing its digest"
    );
    ensure!(
        expected.is_none_or(|e| e == sha),
        "Local input does not match the supplied SHA-256"
    );
    ensure!(
        stage_bytes.is_none_or(|n| n <= size),
        "The stage byte count exceeds the file size"
    );
    let key = hmac::Key::new(hmac::HMAC_SHA256, offer.token.as_bytes());
    let context = if let Some(original) = replace_sha256 {
        serde_json::to_vec(&(
            "ruca-guarded-binary-replace-v1",
            offer.key,
            worktree,
            path,
            size,
            &sha,
            original,
            allow_missing,
        ))?
    } else {
        serde_json::to_vec(&(
            "ruca-resumable-upload-v1",
            offer.key,
            worktree,
            path,
            size,
            &sha,
        ))?
    };
    let context = match folder {
        Some(b) => serde_json::to_vec(&("ruca-folder-file-v1", b.proof, &context))?,
        None => context,
    };
    let proof = hex(hmac::sign(&key, &context).as_ref());
    let nonce = hex(ring::digest::digest(&SHA256, proof.as_bytes()).as_ref());
    let (dir, leaf) = path
        .rsplit_once('/')
        .map_or(("", path), |(d, n)| (&path[..d.len() + 1], n));
    let purpose = if replace_sha256.is_some() {
        "save"
    } else {
        "upload"
    };
    let temp = format!("{dir}.{leaf}.orca-{purpose}-{nonce}");
    let stage = Transfer {
        worktree,
        path,
        temp,
        size,
        sha,
        proof,
        stop: stage_bytes,
        replace_sha256,
        allow_missing,
        folder,
    };
    file.rewind()?;
    Ok((stage, file))
}
pub(super) struct Transfer<'a> {
    worktree: &'a str,
    path: &'a str,
    temp: String,
    size: u64,
    sha: String,
    proof: String,
    stop: Option<u64>,
    folder: Option<Binding<'a>>,
    replace_sha256: Option<&'a str>,
    allow_missing: bool,
}
impl Transfer<'_> {
    pub(super) async fn send<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        conn: &mut Connection<S>,
        mut file: File,
        verify_only: bool,
    ) -> Result<Value> {
        if self.folder.is_none() {
            let status = accepted(timeout(WAIT, conn.request(Query::Status.into())).await??)?;
            ensure!(
                status["capabilities"]
                    .as_array()
                    .is_some_and(|v| v.iter().any(|v| v == RESUMABLE_UPLOAD)),
                "Host did not grant resumable uploads"
            );
            if self.replace_sha256.is_some() {
                ensure!(
                    status["capabilities"]
                        .as_array()
                        .is_some_and(|v| v.iter().any(|c| c == BINARY_REPLACE)),
                    "Host did not grant guarded binary replacement"
                );
            }
        }
        let mut params = json!({"worktree":self.worktree,"relativePath":self.temp,"resumeProof":self.proof,"totalBytes":self.size,"sha256":self.sha});
        if let Some(b) = self.folder {
            b.attach(&mut params);
        }
        let progress = accepted(
            timeout(
                WAIT,
                conn.call("ruca.files.uploadProgress", Some(params.clone())),
            )
            .await??,
        )?;
        let start = progress["bytesReceived"]
            .as_u64()
            .filter(|v| *v <= self.size)
            .context("Invalid accepted offset")?;
        let mut checked = prefix(&mut file, start)?;
        ensure!(
            progress["sha256"] == hex(checked.clone().finish().as_ref()),
            "Accepted prefix does not match the local input"
        );
        let state = progress["state"].as_str().context("Missing upload state")?;
        ensure!(
            matches!(state, "absent" | "receiving" | "committed"),
            "Unknown upload state"
        );
        if state == "committed" {
            ensure!(
                start == self.size && progress["sha256"] == self.sha,
                "Published receipt does not match input"
            );
            let mut reply = json!({"ok":true,"result":{"state":"committed","bytesWritten":self.size,"sha256":self.sha,"resumedFrom":start}});
            if self.folder.is_some() {
                reply["result"]["alreadyCommitted"] = true.into();
            }
            return Ok(reply);
        }
        ensure!(
            !verify_only,
            "A previously confirmed destination file is no longer published"
        );
        let end = self.stop.unwrap_or(self.size);
        let mut offset = start;
        let mut first = state == "absent";
        let mut buf = vec![0u8; UPLOAD_CHUNK_BYTES];
        while first || offset < end {
            let n = end.saturating_sub(offset).min(buf.len() as u64) as usize;
            file.read_exact(&mut buf[..n])?;
            let mut chunk = params.clone();
            chunk["offset"] = offset.into();
            chunk["append"] = (!first).into();
            chunk["contentBase64"] = STANDARD.encode(&buf[..n]).into();
            let reply =
                accepted(timeout(WAIT, conn.call("files.writeBase64Chunk", Some(chunk))).await??)?;
            ensure!(reply["ok"] == true, "Chunk was not acknowledged");
            checked.update(&buf[..n]);
            offset += n as u64;
            first = false;
        }
        if self.stop.is_some() {
            return Ok(
                json!({"ok":true,"result":{"state":"receiving","bytesReceived":offset,"prefixSha256":hex(checked.finish().as_ref()),"resumedFrom":start}}),
            );
        }
        ensure!(
            offset == self.size
                && file.read(&mut [0; 1])? == 0
                && hex(checked.finish().as_ref()) == self.sha,
            "Local input changed while uploading"
        );
        let mut finish = params;
        let obj = finish.as_object_mut().unwrap();
        obj.remove("relativePath");
        obj.insert("tempRelativePath".into(), self.temp.clone().into());
        obj.insert("finalRelativePath".into(), self.path.into());
        let method = if let Some(expected) = self.replace_sha256 {
            obj.insert(
                "bytesPrecondition".into(),
                json!({"expectedSha256": expected, "allowMissing": self.allow_missing}),
            );
            "files.replaceWithUpload"
        } else {
            "files.commitUpload"
        };
        let reply = accepted(timeout(WAIT, conn.call(method, Some(finish))).await??)?;
        if let Some(reason) = reply["diskConflict"].as_str() {
            anyhow::bail!("Destination conflict: {reason}");
        }
        ensure!(reply["ok"] == true, "Publication was not acknowledged");
        Ok(
            json!({"ok":true,"result":{"state":"committed","bytesWritten":self.size,"sha256":self.sha,"resumedFrom":start}}),
        )
    }
}
