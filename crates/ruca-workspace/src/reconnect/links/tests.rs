use super::*;
use std::{fs, process::Command};

fn git(at: &Path, args: &[&str]) -> io::Result<String> {
    let out = Command::new("git")
        .current_dir(at)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", at.join("missing-config"))
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_CONFIG_COUNT")
        .env_remove("GIT_CONFIG_PARAMETERS")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(args)
        .output()?;
    assert!(out.status.success(), "{args:?} {out:?}");
    Ok(String::from_utf8(out.stdout).unwrap().trim_end().to_owned())
}

#[test]
fn moving_a_project_with_no_links_does_not_require_repair() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = canonical_path(temp.path())?;
    let from = dir.join("before");
    let to = dir.join("after");
    fs::create_dir(&to)?;
    git(&to, &["init", "-q", "-b", "main"])?;
    let known = Known::new();
    let links = Links::review(&from, &to, &known)?;
    assert!(links.paths().is_empty() && links.files().is_empty());
    links.repair(&from, &to, &known)?;
    assert!(!to.join(".git/worktrees").exists());
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod linked {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Fixture {
        _temp: tempfile::TempDir,
        from: PathBuf,
        to: PathBuf,
        inner: PathBuf,
        outer: PathBuf,
        known: Known,
    }

    impl Fixture {
        fn new(relative: bool) -> io::Result<Self> {
            let temp = tempfile::tempdir()?;
            let root = canonical_path(temp.path())?;
            let from = root.join("old");
            let to = root.join("deeper/moved project");
            let inner = from.join(".ruca/worktrees/topic");
            let outer = root.join("outside/topic");
            fs::create_dir(&from)?;
            git(&from, &["init", "-q", "-b", "main"])?;
            fs::write(from.join("note"), "original")?;
            git(&from, &["add", "note"])?;
            git(&from, &["commit", "-qm", "base"])?;
            let mut known = Known::new();
            for (i, path) in [&inner, &outer].into_iter().enumerate() {
                let branch = format!("branch-{i}");
                git(
                    &from,
                    &[
                        "worktree",
                        "add",
                        "-qb",
                        &branch,
                        "--",
                        path.to_str().unwrap(),
                        "HEAD",
                    ],
                )?;
                let admin = PathBuf::from(git(path, &["rev-parse", "--absolute-git-dir"])?);
                if relative {
                    // Also exercise relative gitfiles on versions without --relative-paths.
                    let (forward, back) = if i == 0 {
                        (
                            "../../../.git/worktrees/topic",
                            "../../../.ruca/worktrees/topic/.git",
                        )
                    } else {
                        (
                            "../../old/.git/worktrees/topic1",
                            "../../../../outside/topic/.git",
                        )
                    };
                    fs::write(path.join(".git"), format!("gitdir: {forward}\n"))?;
                    fs::write(admin.join("gitdir"), format!("{back}\n"))?;
                }
                known.insert(path.clone(), Checkout::read(&from, path)?);
            }
            fs::create_dir(to.parent().unwrap())?;
            fs::rename(&from, &to)?;
            let inner = to.join(inner.strip_prefix(&from).unwrap());
            Ok(Self {
                _temp: temp,
                from,
                to,
                inner,
                outer,
                known,
            })
        }

        fn review(&self) -> io::Result<Links> {
            Links::review(&self.from, &self.to, &self.known)
        }

        fn apply(&self, plan: &Links) -> io::Result<()> {
            plan.repair(&self.from, &self.to, &self.known)
        }

        fn outer_admin(&self) -> PathBuf {
            self.to.join(".git/worktrees/topic1")
        }
    }

    #[test]
    fn a_renamed_project_keeps_dirty_worktrees_and_retries_a_half_repaired_pair() -> io::Result<()>
    {
        let f = Fixture::new(false)?;
        let admin = f.to.join(".git/worktrees/topic");
        let forward = f.inner.join(".git");
        let outside = f.outer.join(".git");
        let original = fs::read(&forward)?;
        let config = fs::read(f.to.join(".git/config"))?;
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o640))?;
        fs::write(f.outer.join("untracked"), "stay")?;
        fs::write(f.inner.join("note"), "unstaged")?;
        let plan: Links = serde_json::from_slice(&serde_json::to_vec(&f.review()?)?)?;
        assert_eq!(fs::read(&forward)?, original);
        assert_eq!(
            plan.files(),
            [forward.clone(), admin.join("gitdir"), outside.clone()]
        );
        assert_eq!(
            plan.paths(),
            [
                (
                    f.from.join(".ruca/worktrees/topic").as_path(),
                    f.inner.as_path()
                ),
                (f.outer.as_path(), f.outer.as_path()),
            ]
        );
        // An interruption after the first atomic exchange leaves a new file ID.
        let dir = root(&f.inner)?;
        replace(&dir, ".git", &plan.rows[0].forward, || Ok(()))?;
        assert_ne!(fs::read(&forward)?, original);
        assert_eq!(f.review()?.files().len(), 2);
        f.apply(&plan)?;
        assert!(f.review()?.files().is_empty());
        let after = f.review()?;
        f.apply(&plan)?;
        after.validate(&f.from, &f.to, &f.known)?;
        for (old, current) in plan.paths() {
            assert!(Checkout::read(&f.to, current)? == f.known[old]);
            assert_eq!(
                git(current, &["rev-parse", "--show-toplevel"])?,
                current.to_str().unwrap()
            );
        }
        assert_eq!(fs::read(f.to.join(".git/config"))?, config);
        assert_eq!(fs::read_to_string(f.outer.join("untracked"))?, "stay");
        assert_eq!(fs::read_to_string(f.inner.join("note"))?, "unstaged");
        assert_eq!(fs::metadata(outside)?.permissions().mode() & 0o777, 0o640);
        Ok(())
    }

    #[test]
    fn relative_links_retain_their_style_and_only_changed_endpoints_are_written() -> io::Result<()>
    {
        let f = Fixture::new(true)?;
        let plan = f.review()?;
        assert_eq!(
            plan.files(),
            [f.outer.join(".git"), f.outer_admin().join("gitdir")]
        );
        f.apply(&plan)?;
        assert_eq!(
            fs::read_to_string(f.outer.join(".git"))?,
            "gitdir: ../../deeper/moved project/.git/worktrees/topic1\n"
        );
        assert_eq!(
            fs::read_to_string(f.outer_admin().join("gitdir"))?,
            "../../../../../outside/topic/.git\n"
        );
        assert!(f.review()?.files().is_empty());
        Ok(())
    }

    #[test]
    fn stale_identity_and_forged_requests_never_select_a_different_checkout() -> io::Result<()> {
        let f = Fixture::new(false)?;
        let plan = f.review()?;
        let inner = f.inner.join(".git");
        let saved = fs::read(&inner)?;
        let mut fake = plan.clone();
        fake.rows[1].work = f.outer.parent().unwrap().to_owned();
        assert!(f.apply(&fake).is_err());
        let mut fake = plan.clone();
        fake.rows[0].forward.expected = "gitdir: /another-project\n".into();
        assert!(f.apply(&fake).is_err());
        let mut fake = plan.clone();
        fake.rows.pop();
        assert!(f.apply(&fake).is_err());
        let extra = f.to.join(".git/worktrees/unreviewed");
        fs::create_dir(&extra)?;
        assert!(f.apply(&plan).is_err());
        fs::remove_dir(extra)?;
        fs::rename(&f.outer, f.outer.with_file_name("original"))?;
        fs::create_dir(&f.outer)?;
        fs::copy(
            f.outer.with_file_name("original").join(".git"),
            f.outer.join(".git"),
        )?;
        assert!(f.apply(&plan).is_err());
        assert_eq!(fs::read(inner)?, saved);
        Ok(())
    }

    #[test]
    fn locked_external_submodules_and_ambiguous_links_fail_before_any_write() -> io::Result<()> {
        let f = Fixture::new(false)?;
        let plan = f.review()?;
        let untouched = fs::read(f.inner.join(".git"))?;
        let admin = f.outer_admin();
        for marker in ["locked", "index.lock", "gitdir.lock"] {
            fs::write(admin.join(marker), "busy")?;
            assert!(f.apply(&plan).is_err());
            fs::remove_file(admin.join(marker))?;
        }
        fs::create_dir_all(admin.join("modules/other"))?;
        assert!(f.apply(&plan).is_err());
        fs::remove_dir(admin.join("modules/other"))?;
        let link = f.outer.join(".git");
        let saved = fs::read(&link)?;
        for bad in [
            "gitdir: ../../old/.git/worktrees/topic1\n",
            "gitdir: /unrelated\n",
            "ordinary text\n",
        ] {
            fs::write(&link, bad)?;
            assert!(f.review().is_err());
            assert!(f.apply(&plan).is_err());
            assert_eq!(fs::read_to_string(&link)?, bad);
        }
        fs::write(&link, saved)?;
        fs::write(admin.join("commondir"), "../other\n")?;
        assert!(f.review().is_err());
        assert_eq!(fs::read(f.inner.join(".git"))?, untouched);
        Ok(())
    }

    #[test]
    fn a_replaced_file_new_permissions_and_edits_during_staging_are_not_overwritten()
    -> io::Result<()> {
        let f = Fixture::new(false)?;
        let link = f.outer.join(".git");
        fs::set_permissions(&link, fs::Permissions::from_mode(0o600))?;
        let plan = f.review()?;
        fs::set_permissions(&link, fs::Permissions::from_mode(0o640))?;
        assert!(f.apply(&plan).is_err());
        fs::set_permissions(&link, fs::Permissions::from_mode(0o600))?;
        let sibling = f.outer.join("user-file");
        fs::hard_link(&link, &sibling)?;
        assert!(f.review().is_err());
        fs::remove_file(&sibling)?;
        fs::rename(&link, &sibling)?;
        assert!(f.review().is_err());
        symlink(&sibling, &link)?;
        assert!(f.apply(&plan).is_err());
        fs::remove_file(&link)?;
        fs::copy(&sibling, &link)?;
        assert!(f.apply(&plan).is_err());
        let fresh = f.review()?;
        let holder = root(&f.outer)?;
        let attempted = replace(&holder, ".git", &fresh.rows[1].forward, || {
            fs::write(&link, "user edit")
        });
        assert!(attempted.is_err());
        assert_eq!(fs::read_to_string(link)?, "user edit");
        Ok(())
    }
}
