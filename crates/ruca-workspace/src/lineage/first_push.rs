//! A first plain push is for a new branch of this particular checkout, with a single
//! unambiguous destination. All the checks are local. A failed check leaves Git alone.
use super::{Checkout, CreationSource, ProjectKind, Store, git};
use std::{path::Path, time::Duration};

const SETTINGS: &str = concat!(
    r"^(push\.(autosetupremote|default)|remote\..*|",
    r"branch\..*\.(remote|pushremote|merge|rucapushto)|url\..*\.(insteadof|pushinsteadof))$",
);

/// A plain origin, without a push override, a second address or a different tracking branch.
/// Git prints the section and key in lower case, and keeps the case of the subsection.
fn single_origin(config: &str, branch: &str) -> bool {
    let mut origin = None;
    let mut tracking = false;
    let mut rewrites = Vec::new();
    let branch = format!("branch.{branch}");
    for entry in config.split_terminator('\0') {
        let (key, value) = entry.split_once('\n').unwrap_or((entry, ""));
        match key {
            "remote.origin.url" => {
                if origin.replace(value).is_some() || !crate::index::remote::safe_transport(value) {
                    return false;
                }
            }
            // With just a URL Git can set branch.merge, but @{u} still has no tracking ref.
            "remote.origin.fetch"
                if !tracking && value == "+refs/heads/*:refs/remotes/origin/*" =>
            {
                tracking = true
            }
            // A fetch prune or tag preference (including git clone --no-tags)
            // changes neither the push destination nor the branch mapping.
            "remote.origin.prune" | "remote.origin.prunetags" => {}
            "remote.origin.tagopt" if matches!(value, "--no-tags" | "--tags") => {}
            _ if key.starts_with("url.") => rewrites.push(value),
            _ if key.starts_with("branch.")
                && key.rsplit_once('.').map(|p| p.0) != Some(&branch) => {}
            _ => return false,
        }
    }
    tracking && origin.is_some_and(|url| !rewrites.iter().any(|from| url.starts_with(from)))
}

impl Store {
    /// The Git directory and branch to which a session may offer `push.autoSetupRemote`.
    /// An earlier checkout at the same path, or a branch picked later, cannot qualify.
    pub fn first_push(&self, cwd: &Path) -> Option<(String, String)> {
        let cwd = crate::simplified_path(cwd);
        let catalog = self.catalog().ok()?;
        let (project, root, origin) = catalog.projects.iter().find_map(|p| {
            let records = &catalog.worktree_lineage.get(&p.path)?.origins;
            let (root, origin) = cwd
                .ancestors()
                .find_map(|path| Some((path, records.get(path)?)))?;
            Some((p, root, origin))
        })?;
        let branch = origin.first_push_branch.as_ref()?;
        if project.kind != ProjectKind::Git
            || project.path == root
            || catalog
                .archived
                .get(&project.path)
                .is_some_and(|paths| paths.contains(root) || paths.contains(&project.path))
            || origin.creation.source == CreationSource::Unknown
            || Checkout::read(&project.path, root).ok()? != origin.checkout
        {
            return None;
        }

        let ask = |args: &[&str]| {
            let mut cmd = git::git(cwd);
            cmd.env("GIT_NO_LAZY_FETCH", "1")
                .env("GIT_TERMINAL_PROMPT", "0")
                .args(args);
            git::output_within(&mut cmd, Duration::from_secs(1)).ok()
        };
        let read = |args: &[&str]| {
            let output = ask(args)?;
            output
                .status
                .success()
                .then(|| String::from_utf8(output.stdout).ok())?
        };
        let identity = read(&[
            "rev-parse",
            "--absolute-git-dir",
            "--path-format=absolute",
            "--git-common-dir",
            "--show-toplevel",
            "--symbolic-full-name",
            "HEAD",
        ])?;
        let mut lines = identity.lines();
        let admin = lines.next()?;
        let common = Path::new(lines.next()?);
        if common != git::git_folder(&project.path)
            || Path::new(admin).parent()? != common.join("worktrees")
            || Path::new(lines.next()?) != root
            || lines.next()?.strip_prefix("refs/heads/")? != branch
            || lines.next().is_some()
            // An includeIf match must be literal, even with unusual folder names.
            || [admin, branch].iter().any(|s| s.contains(['*', '?', '[', '\\', '"']) || s.contains(char::is_control))
        {
            return None;
        }
        let config = read(&["config", "--includes", "-z", "--get-regexp", SETTINGS])?;
        if !single_origin(&config, branch) {
            return None;
        }
        // Never silently adopt another branch of the same name, even with no upstream set.
        let remote = format!("refs/remotes/origin/{branch}");
        let absent = ask(&["show-ref", "--verify", "--quiet", &remote])?
            .status
            .code()
            == Some(1);
        (absent && Checkout::read(&project.path, root).ok()? == origin.checkout)
            .then(|| (admin.to_owned(), branch.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_preferences_leave_one_default_push_destination() {
        let origin = "remote.origin.url\n/tmp/one\0remote.origin.fetch\n+refs/heads/*:refs/remotes/origin/*\0";
        for preference in [
            "remote.origin.prune\ntrue",
            "remote.origin.prunetags\nfalse",
            "remote.origin.tagopt\n--no-tags",
            "remote.origin.tagopt\n--tags",
        ] {
            let config = format!("{origin}{preference}\0");
            assert!(single_origin(&config, "topic"), "{preference}");
            for conflict in [
                "remote.other.url\n/tmp/other",
                "remote.origin.pushurl\n/tmp/other",
                "remote.origin.fetch\n+refs/heads/topic:refs/remotes/origin/topic",
                "remote.origin.mirror\ntrue",
                "remote.origin.push\nHEAD:main",
                "branch.topic.remote\norigin",
                "push.autosetupremote\nfalse",
                "push.default\nnothing",
            ] {
                assert!(!single_origin(&format!("{config}{conflict}\0"), "topic"));
            }
        }
    }

    #[test]
    fn one_default_destination_without_overrides() {
        let plain = "remote.origin.url\n/tmp/one\0remote.origin.fetch\n+refs/heads/*:refs/remotes/origin/*\0";
        let accepts = |other: &str| single_origin(&format!("{plain}{other}\0"), "new.topic");
        assert!(accepts("branch.other.remote\norigin"));
        assert!(accepts("url./tmp/two.insteadof\n/tmp/another"));
        assert!(!single_origin("", "new.topic"));
        assert!(!single_origin("remote.origin.url\n/tmp/one\0", "new.topic"));
        assert!(!single_origin(
            &plain.replace("/tmp/one", "ext::bad"),
            "new.topic"
        ));
        for entry in [
            "remote.origin.url\n/tmp/two",
            "remote.other.prune\ntrue",
            "remote.origin.tagopt\nunexpected",
            "remote.origin.receivepack\ncustom",
            "remote.origin.unknown\ntrue",
            "remote.other.url\n/tmp/one",
            "remote.origin.pushurl\n/tmp/two",
            "remote.origin.mirror\ntrue",
            "remote.origin.push\nHEAD:main",
            "remote.origin.fetch\n+refs/*:refs/*",
            "remote.origin.fetch\n+refs/heads/*:refs/remotes/origin/*",
            "remote.pushdefault\nfork",
            "branch.new.topic.pushremote\norigin",
            "branch.new.topic.remote\n.",
            "branch.new.topic.merge\nrefs/heads/main",
            "push.autosetupremote",
            "push.autosetupremote\nfalse",
            "push.default\nnothing",
            "url./tmp/two.pushinsteadof\n/tmp/",
            "url./tmp/two.insteadof\n/tmp/one",
        ] {
            assert!(!accepts(entry), "{entry}");
        }
    }
}
