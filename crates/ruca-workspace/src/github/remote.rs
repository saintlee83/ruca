//! Tells from a remote's address whether it is a repository on GitHub.com. That decides where
//! writes and tokens go, so whatever is not certain is not GitHub.com. Nothing is contacted or
//! started to find out.
use super::{full_name, instance::PUBLIC, remote_slug};
use crate::{api::checkout_remote_path, git};
use reqwest::Url;
use std::{io, num::NonZeroU16, path::Path};

/// `owner/name` of the repository on GitHub.com that Git reaches by `address`. The host is
/// github.com, or for SSH also ssh.github.com or a name that the user's SSH configuration has for
/// one of them. A user name, password or token in the address is not told or kept.
pub fn repository_name(address: &str) -> Option<String> {
    read(address, |alias| {
        let home = dirs::home_dir()?;
        // shortcut: only the user's own file is read, add /etc/ssh/ssh_config when someone keeps
        // aliases for GitHub there.
        crate::ssh_config::hostname(&home.join(".ssh/config"), &home, alias)
    })
}

/// [`repository_name`] with the way to look up what an SSH host is called.
fn read(address: &str, real: impl FnOnce(&str) -> Option<String>) -> Option<String> {
    if address.len() > 8192
        || address.contains(['?', '#', '\\'])
        || address.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let (scheme, server, path) = match address.split_once("://") {
        Some((scheme, rest)) => {
            let (server, path) = rest.split_once('/')?;
            (Some(scheme.to_ascii_lowercase()), server, path)
        }
        None => {
            let (server, path) = address.split_once(':')?;
            (None, server, path)
        }
    };
    // What follows the first @ is the host, so a second one makes it no host at all.
    let host = server.split_once('@').map_or(server, |(_, host)| host);
    let (host, port) = match host.split_once(':') {
        Some((host, port)) => (host, Some(port.parse::<NonZeroU16>().ok()?.get())),
        None => (host, None),
    };
    let ssh = match (scheme.as_deref(), port) {
        (None | Some("ssh" | "git+ssh" | "ssh+git"), _) => true,
        (Some("https"), None | Some(443))
        | (Some("http"), None | Some(80))
        | (Some("git"), None | Some(9418)) => false,
        _ => return None,
    };
    let github = |host: &str| {
        host.eq_ignore_ascii_case("github.com")
            || ssh && host.eq_ignore_ascii_case("ssh.github.com")
    };
    // Git for Windows takes one letter before a colon for a drive.
    let named = ssh && !(cfg!(windows) && host.len() == 1);
    let known = github(host) || named && real(host).is_some_and(|host| github(&host));
    if !known {
        return None;
    }
    let path = path.trim_matches('/');
    let path = path
        .len()
        .checked_sub(4)
        .and_then(|at| path.split_at_checked(at))
        .filter(|(_, end)| end.eq_ignore_ascii_case(".git"))
        .map_or(path, |(name, _)| name);
    let name = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    // An encoded slash would make other parts of the path the owner and the name.
    (name.matches('/').count() == path.matches('/').count() && full_name(&name))
        .then(|| name.into_owned())
}

/// `owner/name` of the repository that `address` is for on the server at `web`.
pub(super) fn name_on(web: &Url, address: &str) -> Option<String> {
    if web.origin().ascii_serialization() == PUBLIC {
        return repository_name(address);
    }
    checkout_remote_path(web, address)
        .and_then(remote_slug)
        .map(str::to_owned)
}

/// Where an account that names its host can find the repository of `remote`: at the address Git
/// goes to, and at the one that the checkout itself has.
pub(crate) fn addresses(path: &Path, remote: &str) -> io::Result<Vec<String>> {
    let key = format!("remote.{remote}.url");
    let mut found = Vec::new();
    for args in [
        &["remote", "get-url", "--all", remote][..],
        &["config", "--local", "--no-includes", "--get-all", &key],
    ] {
        let out = git::git(path).args(args).output()?;
        if out.status.success()
            && let Ok(address) = String::from_utf8(out.stdout)
        {
            // More than one address keeps its line break, which no address has.
            found.push(address.trim_end_matches(['\r', '\n']).to_owned());
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the SSH configuration of someone with two accounts.
    fn name(address: &str) -> Option<String> {
        read(address, |alias| match alias {
            "github-work" | "github.com-work" | "work.github.com" => Some("github.com".into()),
            "github-443" => Some("SSH.GitHub.com".into()),
            "github" | "ghe" => Some("github.example.invalid".into()),
            "look" => Some("github.com.evil.example".into()),
            _ => None,
        })
    }

    #[test]
    fn a_repository_on_github_is_known_by_every_address_git_reaches_it_by() {
        for address in [
            "https://github.com/Team/app",
            "https://github.com/Team/app.git",
            "https://github.com/Team/app.git/",
            "https://github.com:443/Team/app.git",
            "HTTPS://GitHub.com/Team/app.GIT",
            "http://github.com/Team/app",
            "git://github.com/Team/app.git",
            "https://user@github.com/Team/app.git",
            "https://user:ghp_secret@github.com/Team/app.git",
            "https://x-access-token:ghs_secret@github.com/Team/app",
            "git@github.com:Team/app.git",
            "git@github.com:Team/app",
            "git@github.com:/Team/app.git",
            "github.com:Team/app.git",
            "org-1234@github.com:Team/app.git",
            "ssh://git@github.com/Team/app.git",
            "ssh://github.com/Team/app.git",
            "ssh://git@github.com:22/Team/app.git",
            "ssh://git@ssh.github.com:443/Team/app.git",
            "git+ssh://git@github.com/Team/app.git",
            "git@ssh.github.com:Team/app.git",
            "git@github-work:Team/app.git",
            "github-work:Team/app",
            "ssh://git@github-work/Team/app.git",
            "git@github.com-work:Team/app.git",
            "git@work.github.com:Team/app.git",
            "git@github-443:Team/app.git",
            "https://github.com/Team/%61pp.git",
        ] {
            assert_eq!(name(address).as_deref(), Some("Team/app"), "{address}");
        }
        for (address, named) in [
            ("https://github.com/Team/.github", "Team/.github"),
            ("git@github.com:Team/name.git.git", "Team/name.git"),
            ("https://github.com/a-b/c_d.e", "a-b/c_d.e"),
        ] {
            assert_eq!(name(address).as_deref(), Some(named));
        }
    }

    #[test]
    fn what_only_looks_like_github_is_refused() {
        for address in [
            // Other hosts, and ones that have the name in them.
            "https://github.com.evil.example/a/b",
            "https://notgithub.com/a/b",
            "https://github.com@evil.example/a/b",
            "https://github.com:x@evil.example/a/b",
            "https://user@github.com@evil.example/a/b",
            "https://user@evil.example@github.com/a/b",
            "https://evil.example/github.com/a/b",
            "https://evil.example/?x=https://github.com/a/b",
            "https://evil.example#@github.com/a/b",
            "https://evil.example\\@github.com/a/b",
            "https://github.com%2eevil.example/a/b",
            "https://github%2ecom/a/b",
            "https://github.com./a/b",
            "https://github.co\u{217f}/a/b",
            "https://www.github.com/a/b",
            "https://gist.github.com/a/b",
            "https://api.github.com/repos/a/b",
            "https://github.example.invalid/a/b",
            "git@github.com.evil.example:a/b.git",
            "git@notgithub.com:a/b.git",
            "github.com@evil.example:a/b.git",
            "ssh://github.com@evil.example/a/b.git",
            "ssh://git@evil.example:22/github.com/a/b",
            // Names of the SSH configuration: for another host, unknown, or not for SSH.
            "git@github:a/b.git",
            "git@ghe:a/b.git",
            "git@look:a/b.git",
            "git@unknown:a/b.git",
            "https://github-work/a/b",
            "https://ssh.github.com/a/b",
            // Ports of something else.
            "https://github.com:8443/a/b",
            "https://github.com:22/a/b",
            "ssh://git@github.com:0/a/b",
            "ssh://git@github.com:/a/b",
            "ssh://git@github.com:99999/a/b",
            // No address of a repository.
            "",
            "a/b",
            "/github.com/a/b",
            "./github.com:a/b",
            "C:\\github.com\\a\\b",
            "file:///github.com/a/b",
            "ext::ssh git@github.com a/b",
            "ext::git@github.com:a/b",
            "mirror::https://github.com/a/b",
            "://github.com/a/b",
            "https://github.com",
            "https://github.com/a",
            "https://github.com/a/b/c",
            "https://github.com/@evil.example/b",
            "https://github.com/a/../b/c",
            "https://github.com/../b",
            "https://github.com/a/..",
            "https://github.com/a/.",
            "https://github.com/a/.git",
            "https://github.com/a/%2e%2e",
            "https://github.com/a%2fb/c",
            "https://github.com/a%2fb",
            "https://github.com/a/b%00",
            "https://github.com/-a/b",
            "https://github.com/a/b?token=x",
            "https://github.com/a/b#c",
            "https://github.com/a/b\nhttps://github.com/c/d",
            " https://github.com/a/b",
            "git@github.com:22/a/b",
        ] {
            assert_eq!(name(address), None, "{address:?}");
        }
    }

    #[test]
    fn a_token_in_an_address_is_in_no_error() {
        for host in ["github.com", "ghe.example.invalid"] {
            let address = "https://someone:ghp_secret@git.example.invalid/a/b.git";
            let error = super::super::binding_repository(host, address).unwrap_err();
            let told = error.to_string();
            assert!(
                !told.contains("ghp_secret") && !told.contains("someone"),
                "{told}"
            );
        }
    }

    #[test]
    fn an_account_for_a_host_follows_the_address_that_git_goes_to() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let git = |args: &[&str]| git::checked(git::git(tmp.path()).args(args).output()?);
        git(&["init", "-q"])?;
        git(&["config", "url.https://github.com/.insteadOf", "gh:"])?;
        git(&["remote", "add", "origin", "gh:Team/app.git"])?;
        let on = |host: &str| -> io::Result<Vec<String>> {
            Ok(addresses(tmp.path(), "origin")?
                .iter()
                .filter_map(|a| super::super::binding_repository(host, a).ok())
                .collect())
        };
        assert_eq!(on("github.com")?, ["Team/app"]);
        assert!(on("ghe.example.invalid")?.is_empty());
        // Two addresses are none.
        git(&["remote", "set-url", "--add", "origin", "gh:Team/other.git"])?;
        assert!(on("github.com")?.is_empty());
        assert!(addresses(tmp.path(), "upstream")?.is_empty());
        Ok(())
    }
}
