//! An owner-selected runtime root, private local feed and exactly one
//! permitted backend transition. No runtime tool or installer is executed.
use crate::shares::{DENIED, Fault, INVALID};
use anyhow::{Context, Result, ensure};
use ruca_remote::managed::{
    self,
    Command::{self, *},
};
use ruca_update::runtime::{
    Runtime,
    paired::{Operation, Review},
};
use same_file::Handle;
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Mutex,
};

#[derive(clap::Args)]
#[group(skip)]
pub(super) struct Options {
    /// Share version and health for this dedicated private backend root.
    #[arg(long, value_name = "ROOT")]
    share_managed_runtime: Option<PathBuf>,
    /// Offer a signed local backend release for verification and temporary staging.
    #[arg(long,num_args=2,value_names=["LOCAL_MANIFEST","PUBLIC_KEY"],requires="share_managed_runtime")]
    offer_managed_release: Vec<PathBuf>,
    /// Authorize exactly one backend transition without restarting any running process.
    #[arg(long, value_enum, requires = "share_managed_runtime")]
    allow_managed_action: Option<Operation>,
}

pub(super) struct Grant {
    root: PathBuf,
    identity: Handle,
    lock: Handle,
    review: Mutex<Review>,
    offer: bool,
    apply: bool,
}
pub(super) fn handles(method: &str) -> bool {
    matches!(
        method,
        "managedServer.status"
            | "managedRuntime.install"
            | "managedServer.update"
            | "managedServer.recover"
            | "managedServer.rollback"
            | "updater.check"
            | "updater.getStatus"
            | "updater.download"
    )
}

const BUSY: Fault = (
    "runtime_busy",
    "The host owner is reviewing this installation",
);
const FAILED: Fault = (
    "runtime_review_required",
    "Review the selected installation and signed release on the host",
);

impl Grant {
    pub(super) fn open<const N: usize>(
        options: Options,
        roots: [&Vec<PathBuf>; N],
        credentials: &[Option<&Path>],
    ) -> Result<Option<Self>> {
        let Some(path) = options.share_managed_runtime else {
            return Ok(None);
        };
        ensure!(
            path.is_absolute(),
            "Choose an absolute managed backend root"
        );
        let root = path
            .parent()
            .context("Missing runtime parent")?
            .canonicalize()?
            .join(path.file_name().context("Missing runtime directory name")?);
        let mut protected = vec![root.clone()];
        let feed = match options.offer_managed_release.as_slice() {
            [] => None,
            [manifest, key] => {
                ensure!(
                    manifest.is_absolute() && key.is_absolute(),
                    "Choose an absolute local manifest and publisher key"
                );
                protected.push(manifest.canonicalize()?);
                protected.push(key.canonicalize()?);
                Some((manifest.clone(), key.clone()))
            }
            _ => anyhow::bail!("Choose exactly one backend release"),
        };
        for path in roots.into_iter().flatten() {
            let path = path.canonicalize()?;
            ensure!(
                !protected.iter().any(|p| p.starts_with(&path)) && !path.starts_with(&root),
                "Keep managed runtime files outside writable workspace grants"
            );
        }
        for source in credentials.iter().flatten() {
            let path = std::path::absolute(source)?;
            let parent = path
                .parent()
                .context("Missing credential parent")?
                .canonicalize()?;
            ensure!(
                !parent.starts_with(&root)
                    && (!path.exists() || !path.canonicalize()?.starts_with(&root)),
                "Keep pairing and host credentials outside the managed backend directory"
            );
        }
        if options.allow_managed_action == Some(Operation::Install) && feed.is_some() {
            ruca_sessions::owner_directory(&root)?;
        }
        let runtime = Runtime::try_open(&root)?;
        let review = Review::capture(&runtime, options.allow_managed_action, feed)?;
        Ok(Some(Self {
            identity: Handle::from_path(&root)?,
            lock: Handle::from_path(root.join("runtime.lock"))?,
            offer: review.offered(),
            apply: options.allow_managed_action.is_some(),
            root,
            review: Mutex::new(review),
        }))
    }
    pub(super) fn capabilities(&self, caps: &mut Vec<Value>) {
        caps.push(json!(managed::CAPABILITY));
        if self.offer {
            caps.push(json!(managed::OFFER));
        }
        if self.apply {
            caps.push(json!(managed::APPLY));
        }
    }
    pub(super) fn staged_releases(&self) -> Option<usize> {
        let review = self.review.try_lock().ok()?;
        Some(usize::from(review.has_staged_copy()))
    }
    fn verify(&self) -> Result<(), Fault> {
        if Handle::from_path(&self.root).map_err(|_| DENIED)? != self.identity
            || Handle::from_path(self.root.join("runtime.lock")).map_err(|_| DENIED)? != self.lock
        {
            return Err(DENIED);
        }
        Ok(())
    }
    pub(super) fn query(&self, method: &str, params: Value) -> Result<Value, Fault> {
        let cmd: Command = serde_json::from_value(json!({(method):params})).map_err(|_| INVALID)?;
        let mut review = self.review.try_lock().map_err(|_| BUSY)?;
        self.verify()?;
        let runtime = Runtime::try_open(&self.root).map_err(|e| {
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::WouldBlock)
            {
                BUSY
            } else {
                DENIED
            }
        })?;
        self.verify()?;
        let result = match cmd {
            Status {} => review.status(&runtime),
            Check {} if self.offer => review.check(&runtime),
            Progress {} if self.offer => review.progress(&runtime),
            Stage { approval } if self.offer => review.stage(&runtime, &approval),
            Install { approval } if review.permits(Operation::Install) => {
                review.apply(&runtime, Operation::Install, &approval)
            }
            Update { approval } if review.permits(Operation::Update) => {
                review.apply(&runtime, Operation::Update, &approval)
            }
            Recover { approval } if review.permits(Operation::Recover) => {
                review.apply(&runtime, Operation::Recover, &approval)
            }
            Rollback { approval } if review.permits(Operation::Rollback) => {
                review.apply(&runtime, Operation::Rollback, &approval)
            }
            _ => return Err(DENIED),
        }
        .map_err(|_| FAILED)?;
        self.verify()?;
        Ok(result)
    }
}
