//! Ask the owner's installed Git for its effective policy, including system and conditional config.
//! The fixed config query reads metadata. It cannot invoke a hook, signer, pager or remote helper.
use super::{BAD, DENIED, Fault, LOCAL, Pinned};
use anyhow::Result;
use cap_std::fs::Dir;
use git2::Signature;
use ruca_workspace::{canonical_path, diagnostics, hook_inspection::source::refs};
use same_file::Handle;
use std::{
    io::{self, Read},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const HOOKS: &[&str] = &[
    "pre-commit",
    "prepare-commit-msg",
    "commit-msg",
    "post-commit",
    "post-index-change",
    "reference-transaction",
    "pre-auto-gc",
];
const KEYS: &str = r"^(user\.(name|email)|author\.(name|email)|committer\.(name|email)|core\.(hookspath|logallrefupdates|sharedrepository|commentchar|commentstring)|hook\..*\.event|commit\.(gpgsign|cleanup)|i18n\.commitencoding|extensions\.refstorage)$";
pub(in crate::git_inspection) struct Git {
    path: PathBuf,
    pin: Handle,
}
#[derive(PartialEq)]
pub(in crate::git_inspection) struct Policy {
    pub name: String,
    pub email: String,
    pub log: bool,
}
fn on(value: &str) -> Option<bool> {
    match value.to_ascii_lowercase().as_str() {
        "true" | "on" | "yes" | "1" | "" => Some(true),
        "false" | "off" | "no" | "0" => Some(false),
        _ => None,
    }
}
impl Git {
    pub fn open(pin: &Pinned) -> Result<Self, Fault> {
        let path = canonical_path(
            &diagnostics::locate("git", &diagnostics::search_path().map_err(|_| LOCAL)?)
                .ok_or(LOCAL)?,
        )
        .map_err(|_| LOCAL)?;
        if path.starts_with(&pin.share.project) || path.starts_with(&pin.share.path) {
            return Err(DENIED);
        }
        Ok(Self {
            pin: Handle::from_path(&path).map_err(|_| LOCAL)?,
            path,
        })
    }
    fn config(&self, pin: &Pinned) -> Result<Vec<u8>, Fault> {
        if Handle::from_path(&self.path).map_err(|_| LOCAL)? != self.pin {
            return Err(LOCAL);
        }
        let mut cmd = Command::new(&self.path);
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_NAMESPACE",
            "GIT_SHALLOW_FILE",
        ] {
            cmd.env_remove(key);
        }
        let mut child = cmd
            .arg("-C")
            .arg(&pin.share.path)
            .args([
                "--no-pager",
                "config",
                "--null",
                "--includes",
                "--get-regexp",
                KEYS,
            ])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| LOCAL)?;
        let out = child.stdout.take().ok_or(LOCAL)?;
        std::thread::scope(|s| {
            let reader = s.spawn(move || {
                let mut bytes = Vec::new();
                out.take(65537).read_to_end(&mut bytes)?;
                io::Result::Ok(bytes)
            });
            let end = Instant::now() + Duration::from_secs(5);
            let status = loop {
                match child.try_wait() {
                    Ok(Some(s)) => break Some(s),
                    Ok(None) if Instant::now() < end => {
                        std::thread::sleep(Duration::from_millis(10))
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                }
            };
            let bytes = reader.join().map_err(|_| LOCAL)?.map_err(|_| LOCAL)?;
            if !status.is_some_and(|s| s.success()) || bytes.len() > 65536 {
                return Err(LOCAL);
            }
            Ok(bytes)
        })
    }
    pub fn policy(&self, pin: &Pinned, common: &Dir) -> Result<Policy, Fault> {
        self.commit_policy(pin, common, false, &[])
    }
    pub(in crate::git_inspection) fn commit_policy(
        &self,
        pin: &Pinned,
        common: &Dir,
        strip_comments: bool,
        more_hooks: &[&str],
    ) -> Result<Policy, Fault> {
        if [
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_AUTHOR_DATE",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            "GIT_COMMITTER_DATE",
        ]
        .iter()
        .any(|key| std::env::var_os(key).is_some())
        {
            return Err(LOCAL);
        }
        if let Some(hooks) = refs::subdir(common, "hooks").map_err(|_| LOCAL)? {
            for hook in HOOKS.iter().chain(more_hooks) {
                match hooks.symlink_metadata(hook) {
                    Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                    _ => return Err(LOCAL),
                }
            }
        }
        let bytes = self.config(pin)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| LOCAL)?;
        let mut p = Policy {
            name: String::new(),
            email: String::new(),
            log: true,
        };
        let mut signing = false;
        for field in text.split_terminator('\0') {
            let (key, value) = field.split_once('\n').unwrap_or((field, ""));
            match key {
                "user.name" => p.name = value.to_owned(),
                "user.email" => p.email = value.to_owned(),
                "commit.gpgsign" => signing = on(value).ok_or(LOCAL)?,
                "core.logallrefupdates" => {
                    p.log = value.eq_ignore_ascii_case("always") || on(value).ok_or(LOCAL)?
                }
                // A shared repository needs Git's configured group/explicit permissions for new refs and logs.
                "core.sharedrepository" if matches!(value, "0" | "false" | "umask") => (),
                "commit.cleanup"
                    if value == "default" || (!strip_comments && value == "whitespace") => {}
                "core.commentchar" | "core.commentstring" if !strip_comments || value == "#" => (),
                "i18n.commitencoding"
                    if value.eq_ignore_ascii_case("UTF-8")
                        || value.eq_ignore_ascii_case("UTF8") => {}
                "extensions.refstorage" if value.eq_ignore_ascii_case("files") => (),
                k if k.starts_with("hook.")
                    && k.ends_with(".event")
                    && !HOOKS.contains(&value)
                    && !more_hooks.contains(&value) => {}
                _ => return Err(LOCAL),
            }
        }
        if signing
            || [&p.name, &p.email].into_iter().any(|v| {
                v.trim() != v
                    || v.is_empty()
                    || v.len() > 1024
                    || v.contains(['<', '>'])
                    || v.chars().any(char::is_control)
            })
        {
            return Err(LOCAL);
        }
        Signature::now(&p.name, &p.email).map_err(|_| BAD)?;
        Ok(p)
    }
}
