use super::*;
use crate::{AddStep, Form, tests::window};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, net::TcpListener, path::Path, time::Instant};

/// A server that takes a connection and never answers, and a repository's URL on it.
fn silent() -> io::Result<(TcpListener, String)> {
    let server = TcpListener::bind("127.0.0.1:0")?;
    let url = format!("https://{}/demo.git", server.local_addr()?);
    Ok((server, url))
}

fn entries(folder: &Path) -> Vec<String> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

/// Draws until `done`.
fn until(h: &mut Harness<'_, Desktop>, done: impl Fn(&Desktop) -> bool) {
    let limit = Instant::now() + Duration::from_secs(60);
    while !done(h.state()) {
        assert!(Instant::now() < limit, "{:?}", h.state().error);
        h.run_steps(2);
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(2);
}

#[test]
fn quitting_during_a_clone_leaves_no_hidden_folder() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let mut h = window(root.path())?;
    let parent = root.path().join("clones");
    fs::create_dir(&parent)?;
    let (_server, url) = silent()?;
    let ctx = h.ctx.clone();
    h.state_mut()
        .start_provision(&ctx, parent.display().to_string(), String::new(), url);
    until(&mut h, |_| !entries(&parent).is_empty());
    h.state().end_provision();
    assert_eq!(entries(&parent), Vec::<String>::new());
    Ok(())
}
