//! Match a private stage to this pairing, destination and exact local content on each invocation.
use super::*;
use orca_transport::catalog::RESUMABLE_UPLOAD;
use ring::hmac;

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
    let mut file = File::open(input)?;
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
    let context = serde_json::to_vec(&(
        "ruca-resumable-upload-v1",
        offer.key,
        worktree,
        path,
        size,
        &sha,
    ))?;
    let proof = hex(hmac::sign(&key, &context).as_ref());
    let nonce = hex(ring::digest::digest(&SHA256, proof.as_bytes()).as_ref());
    let (dir, leaf) = path
        .rsplit_once('/')
        .map_or(("", path), |(d, n)| (&path[..d.len() + 1], n));
    let temp = format!("{dir}.{leaf}.orca-upload-{nonce}");
    let stage = Transfer {
        worktree,
        path,
        temp,
        size,
        sha,
        proof,
        stop: stage_bytes,
    };
    file.rewind()?;
    match route {
        Route::Direct => {
            stage
                .send(timeout(WAIT, Connection::open(offer, true)).await??, file)
                .await
        }
        Route::Ssh(alias) => {
            stage
                .send(
                    timeout(WAIT, super::super::ssh::connect(alias, offer)).await??,
                    file,
                )
                .await
        }
        Route::Wsl(distro) => {
            stage
                .send(
                    timeout(WAIT, super::super::wsl::connect(distro, offer)).await??,
                    file,
                )
                .await
        }
    }
}
struct Transfer<'a> {
    worktree: &'a str,
    path: &'a str,
    temp: String,
    size: u64,
    sha: String,
    proof: String,
    stop: Option<u64>,
}
impl Transfer<'_> {
    async fn send<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        mut conn: Connection<S>,
        mut file: File,
    ) -> Result<Value> {
        let status = accepted(timeout(WAIT, conn.request(Query::Status.into())).await??)?;
        ensure!(
            status["capabilities"]
                .as_array()
                .is_some_and(|v| v.iter().any(|v| v == RESUMABLE_UPLOAD)),
            "Host did not grant resumable uploads"
        );
        let params = json!({"worktree":self.worktree,"relativePath":self.temp,"resumeProof":self.proof,"totalBytes":self.size,"sha256":self.sha});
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
            return Ok(
                json!({"ok":true,"result":{"state":"committed","bytesWritten":self.size,"sha256":self.sha,"resumedFrom":start}}),
            );
        }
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
        let reply = accepted(timeout(WAIT, conn.call("files.commitUpload", Some(finish))).await??)?;
        ensure!(reply["ok"] == true, "Publication was not acknowledged");
        Ok(
            json!({"ok":true,"result":{"state":"committed","bytesWritten":self.size,"sha256":self.sha,"resumedFrom":start}}),
        )
    }
}
