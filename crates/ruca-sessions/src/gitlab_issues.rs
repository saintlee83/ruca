//! Crash-safe paired GitHub and GitLab write receipts. Store hashes and numeric IDs only.
use crate::{invalid, owner_directory, private};
use ring::digest::{SHA256, digest};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

pub struct Claim(File);
pub enum Attempt {
    New(Claim),
    Unknown,
    Confirmed { id: u64, iid: u64 },
}

fn hash(parts: &[&str]) -> io::Result<String> {
    let digest = digest(&SHA256, &serde_json::to_vec(parts)?);
    Ok(digest.as_ref().iter().map(|b| format!("{b:02x}")).collect())
}
impl Attempt {
    pub fn reserve(
        profile: &Path,
        scope: &str,
        operation: &str,
        title: &str,
        body: &str,
    ) -> io::Result<Self> {
        Self::reserve_in(
            profile,
            "gitlab-issue-requests",
            scope,
            operation,
            title,
            body,
        )
    }
    /// One durable claim per original project/pipeline/job. A lost reply is
    /// ambiguous and must not cause a second POST, even after restarting.
    pub fn reserve_retry(profile: &Path, scope: &str, sha: &str, name: &str) -> io::Result<Self> {
        Self::reserve_in(profile, "gitlab-job-retries", scope, "retry", sha, name)
    }
    /// A GitHub UUID is unique across all targets and accounts in this profile.
    /// The caller includes their numeric identities in the content fingerprint.
    pub fn reserve_github(
        profile: &Path,
        operation: &str,
        method: &str,
        contents: &str,
    ) -> io::Result<Self> {
        Self::reserve_in(
            profile,
            "github-write-requests",
            "v1",
            operation,
            method,
            contents,
        )
    }
    fn reserve_in(
        profile: &Path,
        folder: &str,
        scope: &str,
        operation: &str,
        title: &str,
        body: &str,
    ) -> io::Result<Self> {
        let contents = hash(&[title, body])?;
        let key = hash(&[scope, operation])?;
        let dir = owner_directory(&profile.join(folder))?;
        let path = dir.join(key);
        let existing = || {
            private::try_lock(&path, false)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::WouldBlock, "A write is already in progress")
            })
        };
        let mut file = match existing() {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Publish a complete, flushed reservation exactly once, before any HTTP write. An
                // empty or truncated existing receipt must never be mistaken for a fresh request.
                let mut tmp = tempfile::NamedTempFile::new_in(&dir)?;
                writeln!(tmp, "{contents}")?;
                tmp.as_file().sync_all()?;
                tmp.as_file().lock()?;
                match tmp.persist_noclobber(&path) {
                    Ok(file) => {
                        #[cfg(unix)]
                        {
                            File::open(&dir)?.sync_all()?;
                            File::open(profile)?.sync_all()?;
                        }
                        return Ok(Self::New(Claim(file)));
                    }
                    Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => existing()?,
                    Err(e) => return Err(e.error),
                }
            }
            Err(e) => return Err(e),
        };
        #[cfg(windows)]
        if private::file_link_count(&file)? != 1 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut saved = String::new();
        (&mut file).take(130).read_to_string(&mut saved)?;
        let Some(record) = saved.strip_prefix(&format!("{contents}\n")) else {
            return Err(invalid(
                "This request already belongs to different contents",
            ));
        };
        if record.is_empty() {
            return Ok(Self::Unknown);
        }
        let Some((id, iid)) = record
            .strip_suffix('\n')
            .and_then(|r| r.split_once(':'))
            .and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?)))
        else {
            return Err(invalid("Cannot verify the stored write receipt"));
        };
        if id == 0 || iid == 0 || saved.len() >= 130 {
            return Err(invalid("Invalid stored item identities"));
        }
        Ok(Self::Confirmed { id, iid })
    }
}
impl Claim {
    pub fn confirm(mut self, id: u64, iid: u64) -> io::Result<()> {
        let file = &mut self.0;
        if id == 0 || iid == 0 {
            return Err(invalid("Invalid item identity"));
        }
        writeln!(file, "{id}:{iid}")?;
        file.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn github_replay_binds_the_account_operation_and_content_without_storing_plaintext()
    -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = dir.path().canonicalize()?;
        let reserve = |id, method, payload| Attempt::reserve_github(&profile, id, method, payload);
        let private = "account 71, repo 5, request body";
        let Attempt::New(claim) = reserve("a", "comment", private)? else {
            panic!()
        };
        assert!(reserve("a", "comment", private).is_err());
        claim.confirm(91, 7)?;
        assert!(matches!(
            reserve("a", "comment", private)?,
            Attempt::Confirmed { id: 91, iid: 7 }
        ));
        assert!(reserve("a", "comment", "account 72, repo 5, request body").is_err());
        assert!(reserve("a", "edit", private).is_err());
        drop(reserve("b", "comment", private)?);
        assert!(matches!(
            reserve("b", "comment", private)?,
            Attempt::Unknown
        ));
        for record in std::fs::read_dir(profile.join("github-write-requests"))? {
            let saved = std::fs::read_to_string(record?.path())?;
            assert!(!saved.contains("account") && !saved.contains("request body"));
        }
        Ok(())
    }
    #[test]
    fn job_retry_receipts_survive_restart_and_do_not_share_issue_keys() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = dir.path().canonicalize()?;
        let reserve = |scope, sha| Attempt::reserve_retry(&profile, scope, sha, "unit");
        let Attempt::New(claim) = reserve("gitlab:project:job", "sha")? else {
            panic!()
        };
        assert!(reserve("gitlab:project:job", "sha").is_err());
        claim.confirm(27, 3)?;
        assert!(matches!(
            reserve("gitlab:project:job", "sha")?,
            Attempt::Confirmed { id: 27, iid: 3 }
        ));
        assert!(reserve("gitlab:project:job", "changed").is_err());
        assert!(matches!(
            Attempt::reserve(&profile, "gitlab:project:job", "retry", "sha", "unit")?,
            Attempt::New(_)
        ));
        drop(reserve("another", "sha")?);
        assert!(matches!(reserve("another", "sha")?, Attempt::Unknown));
        Ok(())
    }
    #[test]
    fn a_retry_keeps_the_exact_payload_and_never_reopens_an_uncertain_claim() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let profile = dir.path().canonicalize()?;
        let reserve = |id, text| Attempt::reserve(&profile, "project-and-actor", id, "title", text);
        let Attempt::New(claim) = reserve("a", "body")? else {
            panic!("expected new claim")
        };
        assert!(reserve("a", "body").is_err());
        drop(claim);
        assert!(matches!(reserve("a", "body")?, Attempt::Unknown));
        assert!(reserve("a", "other body").is_err());
        let Attempt::New(second) = reserve("b", "body")? else {
            panic!("expected new independent request")
        };
        second.confirm(123, 7)?;
        assert!(matches!(
            reserve("b", "body")?,
            Attempt::Confirmed { id: 123, iid: 7 }
        ));
        let key = hash(&["project-and-actor", "truncated"])?;
        let path = profile.join("gitlab-issue-requests").join(key);
        let file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        file.persist_noclobber(path)?;
        assert!(reserve("truncated", "body").is_err());
        Ok(())
    }
}
