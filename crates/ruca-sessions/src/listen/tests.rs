use super::*;
use crate::{Store, resources::birth};
use rusqlite::params;

/// A session whose program is this test. A folder as the worker cannot start one.
fn session(profile: &std::path::Path) -> io::Result<Session> {
    let store = Store::at(profile)?;
    assert!(store.start(profile, &[], profile).is_err());
    let session = store.open(store.list()?[0].id)?;
    let pid = std::process::id();
    session
        .db
        .execute_batch(&format!(
            "CREATE TABLE resource_root(worker INTEGER,worker_born INTEGER,pid INTEGER,born INTEGER);
             INSERT INTO resource_root VALUES(0,0,{pid},{});
             UPDATE session SET state='running';",
            birth(pid).unwrap()
        ))
        .unwrap();
    Ok(session)
}

fn print(session: &Session, text: &str) {
    let add = "INSERT INTO output SELECT coalesce(max(end),0)+?1,?2 FROM output";
    let row = params![text.len(), text.as_bytes()];
    session.db.execute(add, row).unwrap();
}

#[test]
fn an_agent_is_heard_in_the_output_also_when_a_word_comes_in_two_parts() -> io::Result<()> {
    let temp = tempfile::tempdir()?;
    let session = session(&temp.path().canonicalize()?)?;
    let mut listener = Listener::default();
    let mut hear = |program: &str| {
        listener.listen(&session, program, true).unwrap();
        let word = listener.word.map(|word| (word.state, word.news));
        (listener.agent, word, listener.title().to_owned())
    };
    print(
        &session,
        "\x1b]0;Fix it\x07\x1b]7501;state=working:app=codex\x07",
    );
    let known = |state, news| (Some("codex"), Some((state, news)), "Fix it".to_owned());
    // What was so before the first look is no news.
    assert_eq!(hear("codex"), known(State::Working, false));
    print(&session, "Shall I?\x1b]7501;state=blo");
    assert_eq!(hear("codex"), known(State::Working, false));
    print(&session, "cked:app=codex\x07");
    assert_eq!(hear("codex"), known(State::Waiting, true));
    assert_eq!(hear("codex"), known(State::Waiting, false));
    // Any program can print it: here none is below the session's own.
    assert_eq!(hear("cat"), (None, None, "Fix it".to_owned()));
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn an_agent_is_heard_by_the_report_of_its_hook_while_the_setting_is_on() -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir()?;
    let session = session(&temp.path().canonicalize()?)?;
    let report = session.directory.join("agent-report");
    let says = |state: &str| {
        // A file's time can be a few milliseconds early.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&report, format!("{state} {} claude\n", std::process::id())).unwrap();
        let mode = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(&report, mode).unwrap();
    };
    let mut listener = Listener::default();
    says("waiting");
    listener.listen(&session, "zsh", true)?;
    let word = |listener: &Listener| listener.word.map(|word| (word.state, word.news));
    assert_eq!(listener.agent, Some("claude"));
    assert_eq!(word(&listener), Some((State::Waiting, false)));
    says("done");
    listener.listen(&session, "zsh", true)?;
    assert_eq!(word(&listener), Some((State::Done, true)));
    listener.listen(&session, "zsh", false)?;
    assert_eq!((listener.agent, listener.word), (None, None));
    Ok(())
}
