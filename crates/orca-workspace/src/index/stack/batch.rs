//! Owner-invoked creation of a published branch chain. All writes are single attempts.
use super::{Pair, branch, plan};
use crate::{github, invalid};
mod membership;
mod provider;
use cap_std::fs::Dir;
use membership::{Registration, Stack, registration};
use provider::Forge;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{io, path::Path};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub head: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub draft: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub complete: bool,
    dry_run: bool,
    provider: &'static str,
    repository: String,
    layers: Vec<Progress>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failure: Option<Failure>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    base: String,
    head: String,
    head_oid: String,
    review_action: &'static str,
    review: Option<Review>,
    stack_action: Option<&'static str>,
    stack_number: Option<u64>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Failure {
    head: String,
    phase: &'static str,
    message: String,
    write_may_have_succeeded: bool,
}
#[derive(Clone, Serialize)]
struct Review {
    number: u64,
    url: String,
}

fn positive(v: &Value) -> io::Result<u64> {
    v.as_u64()
        .filter(|&n| n > 0)
        .ok_or_else(|| invalid("Invalid provider record number"))
}

struct Session<'a> {
    path: &'a Path,
    root: Dir,
    api: Forge,
    project_id: u64,
    registered: &'a dyn Fn() -> io::Result<()>,
}
impl Session<'_> {
    fn verify_local(&self, p: &Pair) -> io::Result<()> {
        (self.registered)()?;
        let current = Dir::open_ambient_dir(self.path, cap_std::ambient_authority())?;
        if crate::index::local_files::id(&current)? != crate::index::local_files::id(&self.root)?
            || !self.api.same(&Forge::new(self.path, p)?)
            || branch(self.path, &p.base)? != (p.base_oid.clone(), true)
            || branch(self.path, &p.head)? != (p.head_oid.clone(), true)
        {
            return Err(invalid(
                "Selected account, origin, or local published branch changed",
            ));
        }
        Ok(())
    }
    fn verify(&self, p: &Pair) -> io::Result<()> {
        self.verify_local(p)?;
        if self.api.project_id(&p.repository)? != self.project_id {
            return Err(invalid("Selected provider project changed"));
        }
        self.api.check_tip(&p.base, &p.base_oid)?;
        self.api.check_tip(&p.head, &p.head_oid)
    }
}

pub fn create(
    path: &Path,
    base: &str,
    layers: &[Layer],
    dry_run: bool,
    reviews_only: bool,
    registered: impl Fn() -> io::Result<()>,
) -> io::Result<Report> {
    create_with_events(
        path,
        base,
        layers,
        dry_run,
        reviews_only,
        registered,
        |_| {},
    )
}

pub fn create_with_events(
    path: &Path,
    base: &str,
    layers: &[Layer],
    dry_run: bool,
    reviews_only: bool,
    registered: impl Fn() -> io::Result<()>,
    created: impl Fn(&str),
) -> io::Result<Report> {
    let root = Dir::open_ambient_dir(path, cap_std::ambient_authority())?;
    let branches = layers.iter().map(|l| l.head.clone()).collect::<Vec<_>>();
    let pairs = plan(path, base, &branches)?;
    let mut seen = std::collections::BTreeSet::from([base.to_lowercase()]);
    if branches
        .iter()
        .any(|branch| !seen.insert(branch.to_lowercase()))
    {
        return Err(invalid(
            "Review stack branches must be distinct, including case",
        ));
    }
    for (p, l) in pairs.iter().zip(layers) {
        if !p.branches_published
            || p.commits_ahead == 0
            || l.title.trim().is_empty()
            || l.title.chars().any(char::is_control)
            || l.title.chars().count() + usize::from(l.draft) * 7 > 255
            || l.body.len() > github::MAX_REVIEW_BODY
            || l.body.contains('\0')
        {
            return Err(invalid(
                "Each layer needs published branches with reviewable commits, a single-line title up to 255 characters and a body up to 64 KiB",
            ));
        }
    }
    registered()?;
    let first = &pairs[0];
    let mut api = Forge::new(path, first)?;
    if !dry_run && !api.authenticated() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Select an authenticated account before creating a review stack",
        ));
    }
    let project_id = api.project_id(&first.repository)?;
    if let Forge::Gitlab(a) = &mut api {
        a.pin_project(project_id);
    }
    let s = Session {
        path,
        root,
        api,
        project_id,
        registered: &registered,
    };
    let mut report = Report {
        complete: false,
        dry_run,
        provider: first.provider,
        repository: first.repository.clone(),
        layers: vec![],
        failure: None,
    };
    // A bad later branch or a wrong-base/fork review is diagnosed before any review is opened.
    for p in &pairs {
        s.verify(p)?;
        s.api.lookup(p, project_id, false)?;
    }
    let mut previous: Option<u64> = None;
    for (index, (p, l)) in pairs.iter().zip(layers).enumerate() {
        let mut progress = Progress {
            base: p.base.clone(),
            head: p.head.clone(),
            head_oid: p.head_oid.clone(),
            review_action: "pending",
            review: None,
            stack_action: None,
            stack_number: None,
        };
        let mut phase = "lookup";
        let mut uncertain = false;
        let step = (|| -> io::Result<()> {
            s.verify(p)?;
            let native = matches!(s.api, Forge::Github(_)) && !reviews_only;
            let parent = if native {
                s.api.lookup(p, project_id, true)?.map(|r| r.number)
            } else {
                None
            };
            if native && index > 0 && parent != previous {
                return Err(invalid("The previous layer changed during creation"));
            }
            let existing = s.api.lookup(p, project_id, false)?;
            if native
                && let Forge::Github(a) = &s.api
                && let Some(parent) = parent
            {
                registration(a, parent, existing.as_ref().map(|r| r.number))?;
            }
            let review = if let Some(r) = existing {
                progress.review_action = "reused";
                Some(r)
            } else if dry_run {
                progress.review_action = "wouldCreate";
                None
            } else {
                phase = "createReview";
                s.verify(p)?;
                s.verify_local(p)?;
                uncertain = true;
                let v = s.api.create(p, l)?;
                let r = s.api.review(&v, p, project_id, false)?;
                uncertain = false;
                progress.review_action = "created";
                Some(r)
            };
            progress.review = review.clone();
            if progress.review_action == "created" {
                phase = "confirmReview";
                s.verify(p)?;
                if s.api.lookup(p, project_id, false)?.map(|r| r.number)
                    != review.as_ref().map(|r| r.number)
                {
                    return Err(invalid(
                        "The new open review could not be confirmed; inspect it before retrying",
                    ));
                }
                if let Some(r) = &review {
                    created(&r.url);
                }
            }
            if native && let Forge::Github(a) = &s.api {
                phase = "registerStack";
                if let Some(parent) = parent {
                    s.verify(p)?;
                    let child = review.as_ref().map(|r| r.number);
                    if s.api.lookup(p, project_id, true)?.map(|r| r.number) != Some(parent)
                        || s.api.lookup(p, project_id, false)?.map(|r| r.number) != child
                    {
                        return Err(invalid("Open reviews changed during stack registration"));
                    }
                    match registration(a, parent, child)? {
                        Registration::Existing(n) => {
                            progress.stack_action = Some("reused");
                            progress.stack_number = Some(n);
                        }
                        _ if dry_run => progress.stack_action = Some("wouldRegister"),
                        next => {
                            let child = child
                                .ok_or_else(|| invalid("Missing child review for registration"))?;
                            let edit;
                            let (segments, ids) = match next {
                                Registration::Append(n) => {
                                    edit = n.to_string();
                                    (vec!["stacks", &edit, "add"], vec![child])
                                }
                                _ => (vec!["stacks"], vec![parent, child]),
                            };
                            s.verify_local(p)?;
                            uncertain = true;
                            let response = Stack::parse(&a.json(
                                &segments,
                                &[],
                                Some(json!({"pull_requests":ids})),
                            )?)?;
                            if !response.open
                                || !response.pulls.windows(2).any(|w| w == [parent, child])
                                || matches!(next,Registration::Append(n) if n!=response.number)
                            {
                                return Err(invalid(
                                    "GitHub did not confirm the requested stack membership",
                                ));
                            }
                            uncertain = false;
                            progress.stack_action = Some("registered");
                            progress.stack_number = Some(response.number);
                        }
                    }
                } else if dry_run && index > 0 {
                    progress.stack_action = Some("wouldRegister");
                }
            }
            previous = review.map(|r| r.number);
            Ok(())
        })();
        report.layers.push(progress);
        if let Err(e) = step {
            report.failure = Some(Failure {
                head: p.head.clone(),
                phase,
                message: e.to_string(),
                write_may_have_succeeded: uncertain && e.kind() != io::ErrorKind::PermissionDenied,
            });
            return Ok(report);
        }
    }
    report.complete = true;
    Ok(report)
}
