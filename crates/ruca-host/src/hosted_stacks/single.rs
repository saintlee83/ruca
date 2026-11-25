use super::*;
use ruca_workspace::index::stack::batch::single::{BranchState, Hints};
use std::collections::{HashSet, VecDeque};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Preview {
    repo: String,
    worktree: Option<String>,
    branch: String,
    base: Option<String>,
    has_uncommitted_changes: Option<bool>,
    has_upstream: Option<bool>,
    ahead: Option<u64>,
    behind: Option<u64>,
    current_head_oid: Option<String>,
    #[serde(rename = "linkedGitHubPR")]
    github: Option<u64>,
    #[serde(rename = "fallbackGitHubPR")]
    github_fallback: Option<u64>,
    #[serde(rename = "linkedGitLabMR")]
    gitlab: Option<u64>,
    #[serde(rename = "linkedBitbucketPR")]
    bitbucket: Option<u64>,
    #[serde(rename = "linkedAzureDevOpsPR")]
    azure: Option<u64>,
    #[serde(rename = "linkedGiteaPR")]
    gitea: Option<u64>,
    #[serde(rename = "wakeWslDistro")]
    _wake_wsl_distro: Option<bool>,
}
fn local_head(pin: &Pinned) -> Result<Option<String>, Fault> {
    let v = ref_file(&pin.admin_dir()?, "HEAD", 2048)
        .map_err(|_| DENIED)?
        .ok_or(DENIED)?;
    v.trim_end()
        .strip_prefix("ref: refs/heads/")
        .map(|s| normalized(s, false))
        .transpose()
}
fn reaches(repo: &Repository, start: Oid, needle: Oid) -> Result<Option<bool>, Fault> {
    let deadline = Instant::now() + Duration::from_millis(250);
    let mut visited = HashSet::new();
    let mut queue = VecDeque::from([start]);
    while let Some(oid) = queue.pop_front() {
        if oid == needle {
            return Ok(Some(true));
        }
        if !visited.insert(oid) {
            continue;
        }
        if visited.len() > 4096 || queue.len() > 8192 || Instant::now() > deadline {
            return Ok(None);
        }
        let obj = repo.find_commit(oid).map_err(|_| DENIED)?;
        if obj.parent_count() > 256 {
            return Ok(None);
        }
        queue.extend(obj.parent_ids());
    }
    Ok(Some(false))
}
fn snapshot(
    t: &Target,
    store: &Store,
    chosen: Option<&str>,
    preview: bool,
) -> Result<BranchState, Fault> {
    let repo = t.actual(store)?;
    let refs = Refs::open(repo.object_format(), t.pin.common_dir()?).map_err(|_| DENIED)?;
    let tip = |key: &str| -> Result<Option<Oid>, Fault> {
        refs.read(key)
            .map_err(|_| DENIED)?
            .map(|s| refs.oid(&s).ok_or(DENIED))
            .transpose()
    };
    let mut default = None;
    if let Some(head) = refs.read("refs/remotes/origin/HEAD").map_err(|_| DENIED)?
        && let Some(n) = head.strip_prefix("ref: refs/remotes/origin/")
    {
        let n = normalized(n, false)?;
        if tip(&format!("refs/remotes/origin/{n}"))?.is_some() {
            default = Some(format!("origin/{n}"));
        }
    }
    if default.is_none() {
        for (reference, label) in [
            ("refs/remotes/origin/main", "origin/main"),
            ("refs/remotes/origin/master", "origin/master"),
            ("refs/heads/main", "main"),
            ("refs/heads/master", "master"),
        ] {
            if tip(reference)?.is_some() {
                default = Some(label.into());
                break;
            }
        }
    }
    let candidate = chosen.map(|c| normalized(c, true)).transpose()?;
    let published = |name: &str| tip(&format!("refs/remotes/origin/{name}"));
    let chosen_oid = candidate.as_deref().map(published).transpose()?.flatten();
    let default_base_ref = if candidate.is_some() && (chosen_oid.is_some() || !preview) {
        chosen.map(|s| s.trim().to_owned())
    } else {
        default.or_else(|| chosen.map(str::to_owned))
    };
    let base = default_base_ref
        .as_deref()
        .map(|s| normalized(s, true))
        .transpose()?;
    let base_oid = base
        .as_deref()
        .map(published)
        .transpose()?
        .flatten()
        .map(|id| id.to_string());
    let mut s = BranchState {
        base,
        base_oid,
        default_base_ref,
        ..Default::default()
    };
    let Some(branch) = local_head(&t.pin)? else {
        s.name = "HEAD".into();
        return Ok(s);
    };
    let local = tip(&format!("refs/heads/{branch}"))?;
    s.head_oid = local.map(|v| v.to_string());
    s.name = branch;
    let (_, nested) = t.pin.share.active(store)?;
    if nested.is_empty() {
        s.dirty = match dirty(&repo).map_err(|_| DENIED)? {
            None => Some(false),
            Some("dirty") => Some(true),
            _ => None,
        };
    }
    s.upstream =
        crate::git_inspection::source_links::origin_upstream(&repo, &t.pin.common_dir()?, &s.name)?;
    if s.upstream {
        let tracked = published(&s.name)?;
        match (local, tracked) {
            (Some(local), Some(remote)) if local != remote => {
                match reaches(&repo, local, remote)? {
                    Some(true) => s.ahead = true,
                    Some(false) => s.behind = true,
                    None => s.dirty = None,
                }
            }
            (_, None) => s.upstream = false,
            _ => (),
        }
    }
    Ok(s)
}
fn validate_selector(repo: &str, worktree: Option<&str>) -> Result<(), Fault> {
    if repo.is_empty()
        || repo.len() > 4096
        || worktree.is_some_and(|s| s.is_empty() || s.len() > 4096)
    {
        Err(INVALID)
    } else {
        Ok(())
    }
}
impl Grants {
    pub(crate) fn preview(&self, store: &Store, v: &Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let p: Preview = serde_json::from_value(v.clone()).map_err(|_| INVALID)?;
        validate_selector(&p.repo, p.worktree.as_deref())?;
        if [
            p.github,
            p.github_fallback,
            p.gitlab,
            p.bitbucket,
            p.azure,
            p.gitea,
        ]
        .into_iter()
        .flatten()
        .any(|id| !(1..=9_007_199_254_740_991).contains(&id))
        {
            return Err(INVALID);
        }
        let t = self.target(&p.repo, p.worktree.as_deref())?;
        let _slot = t.slot.try_acquire().map_err(|_| {
            (
                "hosted_review_busy",
                "Review lookup is busy for this checkout",
            )
        })?;
        let actual = snapshot(t, store, p.base.as_deref(), true)?;
        let mut s = actual.clone();
        let requested = if p.branch == "HEAD" {
            "HEAD".to_owned()
        } else {
            normalized(&p.branch, false)?
        };
        if requested != s.name {
            return Err(DENIED);
        }
        if let Some(h) = p.current_head_oid
            && s.head_oid.as_deref() != Some(&h)
        {
            return Err(("branch_changed", "The selected worktree HEAD changed"));
        }
        if p.has_uncommitted_changes == Some(true) {
            s.dirty = Some(true);
        }
        if p.has_upstream == Some(false) {
            s.upstream = false;
        }
        s.ahead |= p.ahead.is_some_and(|n| n > 0);
        s.behind |= p.behind.is_some_and(|n| n > 0);
        let hints = if t.auth.provider() == "github" {
            Hints {
                linked: p.github,
                fallback: p.github_fallback,
            }
        } else {
            Hints {
                linked: match t.auth.provider() {
                    "azure-devops" => p.azure,
                    "gitea" => p.gitea,
                    "bitbucket" => p.bitbucket,
                    _ => p.gitlab,
                },
                fallback: None,
            }
        };
        let result = t
            .auth
            .eligibility(t.remote_id, &s, &hints, p.has_upstream.is_some());
        let now = snapshot(t, store, p.base.as_deref(), true)?;
        if now != actual {
            return Err((
                "branch_changed",
                "The branch changed during hosted review lookup",
            ));
        }
        Ok(result)
    }
    pub(crate) fn create_one(&self, store: &Store, v: &Value) -> Result<Value, Fault> {
        if !self.enabled() {
            return Err(DENIED);
        }
        let input: Input = serde_json::from_value(v.clone()).map_err(|_| INVALID)?;
        validate_selector(&input.repo, input.worktree.as_deref())?;
        if input.provider.len() > 32
            || input.title.trim().is_empty()
            || input.title.len() > 1024
            || input.title.chars().any(char::is_control)
            || input
                .body
                .as_deref()
                .is_some_and(|s| s.len() > 65536 || s.contains('\0'))
        {
            return Err(INVALID);
        }
        let t = self.target(&input.repo, input.worktree.as_deref())?;
        let _slot = t.slot.try_acquire().map_err(|_| {
            (
                "hosted_review_busy",
                "Review creation is busy for this checkout",
            )
        })?;
        t.actual(store)?;
        if input.provider != t.auth.provider() {
            return Ok(
                json!({"ok":false,"code":"unsupported_provider","reason":if matches!(input.provider.as_str(),"github"|"gitlab"|"gitea"|"bitbucket"|"azure-devops"){"unsupported_provider"}else{"provider_not_supported"},"error":"The selected provider does not serve this registered checkout."}),
            );
        }
        let s = snapshot(t, store, Some(&input.base), false)?;
        if let Some(head) = input.head
            && normalized(&head, false)? != s.name
        {
            return Ok(failure("branch_changed", "validation"));
        }
        let deadline = Instant::now() + Duration::from_secs(90);
        let check = || -> io::Result<()> {
            if Instant::now() > deadline {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Review creation deadline",
                ));
            }
            let now =
                snapshot(t, store, Some(&input.base), false).map_err(|e| io::Error::other(e.1))?;
            if now != s {
                return Err(io::Error::other("Branch state changed"));
            }
            Ok(())
        };
        let layer = Layer {
            head: s.name.clone(),
            title: input.title,
            body: input.body.unwrap_or_default(),
            draft: input.draft.unwrap_or(false),
        };
        let response = t.auth.create_review(
            t.remote_id,
            &s,
            layer,
            check,
            |l| {
                if input.use_template == Some(true) && l.body.trim().is_empty() {
                    let repo = t.actual(store).map_err(|e| io::Error::other(e.1))?;
                    let format = repo.object_format();
                    let id = Oid::from_str_ext(s.head_oid.as_deref().unwrap_or(""), format)
                        .map_err(io::Error::other)?;
                    let git = t
                        .pin
                        .hook_source(&repo)
                        .map_err(|e| io::Error::other(e.1))?;
                    l.body = ruca_workspace::hook_inspection::source::hosted_review_template(
                        git,
                        store.profile_dir(),
                        id,
                        t.auth.provider() == "gitlab",
                    )?;
                }
                Ok(())
            },
            |u| store.count_created_review(u),
        );
        t.actual(store)?;
        match response {
            Ok(v) => Ok(v),
            Err(_) => Ok(failure("branch_status_unverified", "validation")),
        }
    }
}
