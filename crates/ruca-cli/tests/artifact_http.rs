use serde_json::Value;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Output, Stdio},
    thread,
    time::{Duration, Instant},
};

struct Owner {
    root: PathBuf,
    profile: PathBuf,
}
impl Owner {
    fn cmd(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ruca"));
        c.current_dir(&self.root).env("RUCA_HOME", &self.profile);
        c
    }
    fn raw(&self, args: &[&str]) -> Output {
        self.cmd().args(args).arg("--json").output().unwrap()
    }
    fn ok(&self, args: &[&str]) -> Value {
        let o = self.raw(args);
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        serde_json::from_slice::<Value>(&o.stdout).unwrap()["result"].clone()
    }
    fn artifact(&self, args: &[&str]) -> Value {
        let mut a = vec!["artifact", "--worktree", self.root.to_str().unwrap()];
        a.extend_from_slice(args);
        self.ok(&a)
    }
    fn serve(&self, bind: &str) -> (Server, SocketAddr, String) {
        let mut c = Server(
            self.cmd()
                // Windows locks a process's working directory against renames.
                // Keep the server outside the worktree that the test replaces.
                .current_dir(self.root.parent().unwrap())
                .args([
                    "artifact",
                    "--worktree",
                    self.root.to_str().unwrap(),
                    "serve",
                    "--listen",
                    bind,
                    "--json",
                ])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let mut ready = String::new();
        BufReader::new(c.0.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        let cfg = serde_json::from_str::<Value>(&ready).unwrap()["result"]["server"].clone();
        (
            c,
            cfg["listen"].as_str().unwrap().parse().unwrap(),
            cfg["origin"].as_str().unwrap().to_owned(),
        )
    }
}
struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn request(addr: SocketAddr, host: &str, path: &str, method: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(3)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write!(
        s,
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut o = String::new();
    s.read_to_string(&mut o).unwrap();
    let (h, b) = o.split_once("\r\n\r\n").unwrap();
    (
        h.split_whitespace().nth(1).unwrap().parse().unwrap(),
        h.to_ascii_lowercase(),
        b.to_owned(),
    )
}
fn add(user: &Owner, path: &Path) {
    user.ok(&[
        "repo",
        "add",
        "--kind",
        "folder",
        "--path",
        path.to_str().unwrap(),
    ]);
}
#[test]
fn owner_links_serve_rendered_current_snapshots_and_revoke_on_localhost() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("docs");
    fs::create_dir(&root).unwrap();
    let user = Owner {
        root: root.clone(),
        profile: t.path().join("profile"),
    };
    add(&user, &root);
    fs::write(
        root.join("doc.md"),
        "# Published\n\n**text**\n\n<script>test()</script>",
    )
    .unwrap();
    let m = user.artifact(&["publish", "--source-key", "notes", "--file", "doc.md"])["artifact"]
        .clone();
    let id = m["slug"].as_str().unwrap();
    let (srv, addr, origin) = user.serve("127.0.0.1:0");
    let host = addr.to_string();
    let get = |path: &str| request(addr, &host, path, "GET");
    assert_eq!(get(&format!("/a/{id}")).0, 404);
    let issue = |rev: &str, ttl: &str| {
        user.artifact(&[
            "share",
            id,
            "--revision",
            rev,
            "--expires-in",
            ttl,
            "--origin",
            &origin,
        ])["link"]
            .clone()
    };
    let l = issue("1", "90");
    let link = l["shareUrl"].as_str().unwrap();
    let receipt = l["shareId"].as_str().unwrap();
    let path = link.strip_prefix(&origin).unwrap();
    assert_eq!(issue("1", "1"), l);
    assert_eq!(
        user.artifact(&["shared-link", "--source-key", "notes"])["link"],
        l
    );
    let (code, h, html) = get(path);
    assert_eq!(code, 200);
    assert!(
        h.contains("cache-control: no-store")
            && h.contains("content-security-policy: sandbox")
            && h.contains("referrer-policy: no-referrer")
    );
    assert!(
        html.contains("<h1>Published</h1>")
            && html.contains("<strong>text</strong>")
            && html.contains("&lt;script&gt;")
            && !html.contains("<script>"),
        "{html}"
    );
    let (code, head, payload) = request(addr, &host, path, "HEAD");
    assert_eq!(code, 200);
    assert!(payload.is_empty());
    assert!(head.contains(&format!("content-length: {}", html.len())));
    assert_eq!(request(addr, "unrelated.invalid", path, "GET").0, 404);
    assert_eq!(request(addr, &host, path, "POST").0, 405);
    assert_eq!(get(&format!("{path}?probe=1")).0, 404);
    drop(srv);
    let (srv, restored, restored_origin) = user.serve(&host);
    assert_eq!(restored, addr);
    assert_eq!(restored_origin, origin);
    fs::write(root.join("page.html"), "<h1>Updated snapshot</h1>").unwrap();
    assert!(get(path).2.contains("Published"));
    user.artifact(&["update", id, "--revision", "1", "--file", "page.html"]);
    assert_eq!(get(path).2, "<h1>Updated snapshot</h1>");
    assert!(
        !user
            .raw(&[
                "artifact",
                "--worktree",
                root.to_str().unwrap(),
                "unshare",
                id,
                "--revision",
                "1",
                "--share-id",
                receipt
            ])
            .status
            .success()
    );
    assert_eq!(
        user.artifact(&["unshare", id, "--revision", "2", "--share-id", receipt])["revoked"],
        true
    );
    assert_eq!(get(path).0, 404);
    assert!(user.artifact(&["shared-link", "--source-key", "notes"])["link"].is_null());
    assert_eq!(user.artifact(&["show", id])["artifact"]["revision"], 2);
    // Long enough for a slow machine to read it once before it expires.
    let exp = issue("2", "5");
    let old = exp["shareUrl"]
        .as_str()
        .unwrap()
        .strip_prefix(&origin)
        .unwrap();
    assert_ne!(path, old);
    assert_eq!(get(old).0, 200);
    let stop = Instant::now() + Duration::from_secs(15);
    while get(old).0 == 200 {
        assert!(Instant::now() < stop);
        thread::sleep(Duration::from_millis(40));
    }
    assert_eq!(get(old).0, 404);
    assert!(user.artifact(&["shared-link", "--source-key", "notes"])["link"].is_null());
    let current = issue("2", "90");
    let live = current["shareUrl"]
        .as_str()
        .unwrap()
        .strip_prefix(&origin)
        .unwrap();
    assert_ne!(live, old);
    user.ok(&["repo", "remove", "--repo", root.to_str().unwrap()]);
    assert_eq!(get(live).0, 404);
    add(&user, &root);
    assert_eq!(get(live).0, 404);
    let renewed = issue("2", "90");
    let next = renewed["shareUrl"]
        .as_str()
        .unwrap()
        .strip_prefix(&origin)
        .unwrap();
    assert_ne!(live, next);
    assert_eq!(get(next).0, 404);
    drop(srv);
    let (_fresh, _, _) = user.serve(&host);
    assert_eq!(get(next).0, 200);
    fs::rename(&root, t.path().join("previous")).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(t.path().join("previous"), &root).unwrap();
        assert_eq!(get(next).0, 404);
        fs::remove_file(&root).unwrap();
    }
    fs::create_dir(&root).unwrap();
    assert_eq!(get(next).0, 404);
}
