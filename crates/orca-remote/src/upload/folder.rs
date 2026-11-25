//! Original directory-create and chunk-publication calls on one pinned runtime connection.
use super::{
    resume::{self, Binding},
    *,
};
use orca_workspace::file_import::manifest::{Entry, FolderSource};
use ring::hmac;
use std::path::PathBuf;

pub struct Selection {
    pub worktree: String,
    pub path: String,
    pub input: PathBuf,
    pub stop_after: Option<usize>,
}
pub async fn run(
    offer: Offer,
    route: Route<'_>,
    selection: Selection,
    protected: &[&Path],
    credential: Option<&File>,
) -> Result<Value> {
    let path = &selection.path;
    ensure!(
        !path.is_empty()
            && path.len() <= 4096
            && !path.contains('\\')
            && path.split('/').all(|p| !p.is_empty()
                && !p.starts_with('.')
                && !p.contains(':')
                && !p.chars().any(char::is_control)),
        "Choose a relative non-hidden destination folder"
    );
    let src = FolderSource::open(&selection.input, protected, credential)?;
    ensure!(
        src.entries.iter().all(|e| path.split('/').count()
            + if e.path.is_empty() {
                0
            } else {
                e.path.split('/').count()
            }
            <= 32
            && path.len() + 1 + e.path.len() <= 4096),
        "Destination paths exceed host limits"
    );
    ensure!(
        selection
            .stop_after
            .is_none_or(|n| n > 0 && n <= src.entries.len()),
        "Choose an entry count within the local manifest"
    );
    let key = hmac::Key::new(hmac::HMAC_SHA256, offer.token.as_bytes());
    let input = serde_json::to_vec(&(
        "ruca-folder-upload-v1",
        offer.key,
        &selection.worktree,
        path,
        &src.digest,
    ))?;
    let proof = hmac::sign(&key, &input)
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let binding = Binding {
        root: path,
        proof: &proof,
    };
    let op = Import {
        offer: &offer,
        selection: &selection,
        src: &src,
        binding,
    };
    match route {
        Route::Direct => {
            op.send(timeout(WAIT, Connection::open(offer.clone(), true)).await??)
                .await
        }
        Route::Ssh(alias) => {
            op.send(timeout(WAIT, crate::ssh::connect(alias, offer.clone())).await??)
                .await
        }
        Route::Wsl(distro) => {
            op.send(timeout(WAIT, crate::wsl::connect(distro, offer.clone())).await??)
                .await
        }
    }
}
struct Import<'a> {
    offer: &'a Offer,
    selection: &'a Selection,
    src: &'a FolderSource,
    binding: Binding<'a>,
}
impl Import<'_> {
    async fn send<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        mut conn: Connection<S>,
    ) -> Result<Value> {
        let status = accepted(timeout(WAIT, conn.request(Query::Status.into())).await??)?;
        ensure!(
            status["capabilities"].as_array().is_some_and(|v| v
                .iter()
                .any(|x| x == orca_transport::catalog::FOLDER_UPLOAD)),
            "Host did not grant folder uploads"
        );
        let mut confirmed = Vec::new();
        let mut failed = String::new();
        let mut outcome = "complete";
        let run: Result<()> = async {
            for verify in [false, true] {
                self.src.verify()?;
                for entry in &self.src.entries {
                    let root = &self.selection.path;
                    let path = if entry.path.is_empty() {
                        root.clone()
                    } else {
                        format!("{root}/{}", entry.path)
                    };
                    failed.clone_from(&path);
                    let resumed = self.entry(&mut conn, entry, &path, verify).await?;
                    if !verify {
                        let kind = if entry.directory { "directory" } else { "file" };
                        confirmed.push(json!({"path":path, "kind":kind, "resumed":resumed}));
                        if self.selection.stop_after == Some(confirmed.len())
                            && confirmed.len() < self.src.entries.len()
                        {
                            outcome = "paused";
                            return Ok(());
                        }
                    }
                }
            }
            self.src.verify()?;
            Ok(())
        }
        .await;
        let mut result = json!({"state":outcome,"destination":self.selection.path,"manifestSha256":self.src.digest,"totalEntries":self.src.entries.len(),"acknowledged":confirmed});
        if let Err(e) = run {
            result["state"] = "partial".into();
            result["failedAt"] = failed.into();
            result["reason"] = e.to_string().into();
            return Ok(json!({"ok":false,"result":result}));
        }
        Ok(json!({"ok":true,"result":result}))
    }

    async fn entry<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        conn: &mut Connection<S>,
        entry: &Entry,
        path: &str,
        verify: bool,
    ) -> Result<bool> {
        if entry.directory {
            let mut params = json!({"worktree":self.selection.worktree, "relativePath":path});
            self.binding.attach(&mut params);
            if verify {
                params["verifyOnly"] = true.into();
            }
            let response = accepted(
                timeout(WAIT, conn.call("files.createDirNoClobber", Some(params))).await??,
            )?;
            ensure!(response["ok"] == true, "Directory was not acknowledged");
            let reused = response["resumed"]
                .as_bool()
                .context("Directory receipt missing")?;
            ensure!(!verify || reused, "A confirmed directory lost its receipt");
            return Ok(reused);
        }
        let file = self.src.open_file(entry)?;
        let options = resume::Options {
            expected: Some(&entry.sha256),
            ..Default::default()
        };
        let (transfer, file) = resume::prepare(
            self.offer,
            &self.selection.worktree,
            path,
            file,
            options,
            Some(self.binding),
        )?;
        let reply = transfer.send(conn, file, verify).await?;
        ensure!(
            reply["result"]["bytesWritten"] == entry.size,
            "Size mismatch after publication"
        );
        self.src.open_file(entry)?;
        Ok(reply["result"]["alreadyCommitted"] == true
            || reply["result"]["resumedFrom"]
                .as_u64()
                .is_some_and(|n| n > 0))
    }
}
