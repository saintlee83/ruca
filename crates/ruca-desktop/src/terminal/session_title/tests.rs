use super::*;
use serde_json::json;
use std::io::Write;

fn argv(line: &str) -> Vec<OsString> {
    line.split(' ').map(OsString::from).collect()
}

struct Claude {
    _root: tempfile::TempDir,
    file: PathBuf,
    history: History,
}

impl Claude {
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let id = Uuid::new_v4();
        let project = root.path().join("projects/-work-app");
        fs::create_dir_all(&project)?;
        // Another conversation in the same folder, written to as well.
        let other = Uuid::new_v4();
        fs::write(
            project.join(format!("{other}.jsonl")),
            format!(
                "{}\n",
                json!({"type":"ai-title","aiTitle":"Other","sessionId":other})
            ),
        )?;
        Ok(Self {
            file: project.join(format!("{id}.jsonl")),
            history: History::new(Provider::Claude, id, root.path().to_owned()),
            _root: root,
        })
    }

    fn append(&self, text: &str) -> io::Result<()> {
        fs::File::options()
            .create(true)
            .append(true)
            .open(&self.file)?
            .write_all(text.as_bytes())
    }

    fn title(&mut self) -> Option<&str> {
        self.history.refresh();
        self.history.title()
    }

    fn record(&self, kind: &str, key: &str, title: &str) -> String {
        json!({"type":kind,key:title,"sessionId":self.history.id}).to_string() + "\n"
    }
}

#[test]
fn only_a_command_naming_one_conversation_selects_a_history() {
    let id = Uuid::new_v4();
    let other = Uuid::new_v4();
    for (line, provider) in [
        (format!("claude --resume {id}"), Provider::Claude),
        (
            format!("/opt/bin/claude --model opus -r {id}"),
            Provider::Claude,
        ),
        (
            format!("env A=1 claude --session-id={id}"),
            Provider::Claude,
        ),
        (
            format!("claude --resume {other} --fork-session --session-id {id}"),
            Provider::Claude,
        ),
        (format!("codex --yolo resume {id}"), Provider::Codex),
    ] {
        assert_eq!(launched(&argv(&line)), Some((provider, id)), "{line}");
    }
    for line in [
        "claude".to_owned(),
        "claude --continue".into(),
        "claude --resume".into(),
        "claude --resume parser".into(),
        format!("claude --resume {id} --fork-session"),
        format!("claude --resume {id} --session-id {other}"),
        format!("claude -- --resume {id}"),
        format!("claude {id}"),
        "codex resume --last".into(),
        format!("codex fork {id}"),
        format!("gemini --resume {id}"),
        format!("zsh -c claude --resume {id}"),
        format!("env HOME=/other claude --resume {id}"),
        format!("env A=1 CLAUDE_CONFIG_DIR=/other claude --resume {id}"),
        format!("env CODEX_HOME=/other codex resume {id}"),
    ] {
        assert_eq!(launched(&argv(&line)), None, "{line}");
    }
}

#[test]
fn a_claude_name_follows_appends_and_the_users_name_wins() -> io::Result<()> {
    let mut claude = Claude::new()?;
    assert_eq!(claude.title(), None);
    claude.append("{\"type\":\"user\",\"message\":{\"content\":\"hello\"}}\n")?;
    assert_eq!(claude.title(), None);
    claude.append(&claude.record("ai-title", "aiTitle", "First"))?;
    assert_eq!(claude.title(), Some("First"));

    // Another conversation's record, a long line and a line still being written.
    let foreign = json!({"type":"custom-title","customTitle":"Foreign","sessionId":Uuid::new_v4()});
    claude.append(&format!("{foreign}\n"))?;
    claude.append(&format!(
        "{{\"type\":\"user\",\"x\":\"{}\"}}\n",
        "x".repeat(200_000)
    ))?;
    let next = claude.record("ai-title", "aiTitle", "Second");
    let (start, end) = next.split_at(20);
    claude.append(start)?;
    assert_eq!(claude.title(), Some("First"));
    claude.append(end)?;
    assert_eq!(claude.title(), Some("Second"));
    assert_eq!(claude.history.seen.offset, claude.file.metadata()?.len());

    claude.append(&claude.record("custom-title", "customTitle", "Mine"))?;
    claude.append(&claude.record("ai-title", "aiTitle", "Third"))?;
    assert_eq!(claude.title(), Some("Mine"));
    claude.append(&claude.record("custom-title", "customTitle", ""))?;
    assert_eq!(claude.title(), Some("Third"));

    // Moved to another project, then gone.
    let moved = claude.file.parent().unwrap().with_file_name("-work-other");
    fs::create_dir(&moved)?;
    let moved = moved.join(claude.file.file_name().unwrap());
    fs::rename(&claude.file, &moved)?;
    assert_eq!(claude.title(), Some("Third"));
    fs::remove_file(moved)?;
    assert_eq!(claude.title(), None);
    Ok(())
}

#[test]
fn an_unchanged_history_is_not_read_and_growth_reads_only_the_new_part() -> io::Result<()> {
    let mut claude = Claude::new()?;
    claude.append(&claude.record("ai-title", "aiTitle", "Before"))?;
    assert_eq!(claude.title(), Some("Before"));
    assert!(claude.history.read()?.is_none());
    // The same size and time with other bytes shows that nothing was read again.
    let modified = claude.file.metadata()?.modified()?;
    fs::write(&claude.file, claude.record("ai-title", "aiTitle", "Hidden"))?;
    fs::File::options()
        .write(true)
        .open(&claude.file)?
        .set_modified(modified)?;
    assert_eq!(claude.title(), Some("Before"));
    claude.append("{\"type\":\"user\"}\n")?;
    assert_eq!(claude.title(), Some("Before"));
    // A shorter file is a new one.
    fs::write(&claude.file, claude.record("ai-title", "aiTitle", "New"))?;
    assert_eq!(claude.title(), Some("New"));
    Ok(())
}

#[test]
fn a_codex_thread_takes_its_latest_index_name_only() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let index = root.path().join("session_index.jsonl");
    let [id, other] = [Uuid::new_v4(), Uuid::new_v4()];
    let mut codex = History::new(Provider::Codex, id, root.path().to_owned());
    let line = |id: Uuid, name: &str| json!({"id":id,"thread_name":name}).to_string() + "\n";
    let names = [
        line(id, "Old"),
        line(other, "Other"),
        line(id, "New"),
        line(id, " "),
    ];
    fs::write(&index, names.concat() + "{\"id\":")?;
    codex.refresh();
    assert_eq!(codex.title(), Some("New"));
    // Codex rewrites the index when a thread is removed, and it can be longer.
    fs::write(&index, line(other, &"Other".repeat(60)))?;
    codex.refresh();
    assert_eq!(codex.title(), None);
    Ok(())
}

#[test]
fn titles_are_one_bounded_line_without_hidden_characters() {
    assert_eq!(
        clean("Fix\n\u{202e}the\u{2069}\t\u{1b}[31mbug\u{200b}\u{0}").as_deref(),
        Some("Fix the [31mbug")
    );
    assert_eq!(clean("한글 제목 👩‍💻").as_deref(), Some("한글 제목 👩‍💻"));
    assert_eq!(clean(&"a".repeat(500)).unwrap().len(), 96);
    assert_eq!(clean(" \u{202e}\u{200b} "), None);
    assert_eq!(clean("<system-reminder>x</system-reminder>"), None);
}

#[test]
fn a_command_that_leaves_the_conversation_is_noticed() {
    let left = |parts: &[&str]| {
        let mut follow = Follow::at(Provider::Claude, Uuid::new_v4(), PathBuf::new());
        parts.iter().any(|part| follow.left(part.as_bytes()))
    };
    assert!(left(&["/", "c", "l", "\r"]));
    assert!(left(&["\u{1b}[200~/resume other\u{1b}[201~", "\r"]));
    assert!(left(&["hello", "\u{3}", "/newx", "\u{7f}", "\r"]));
    assert!(left(&["hello", "\u{1b}[99;5u", "/\u{1b}[47;1:3u", "new\r"]));
    // Every key as a Kitty report, with and without alternate keys, events and text.
    assert!(left(&[
        "\u{1b}[47u",
        "\u{1b}[110;1:1u",
        "\u{1b}[110;1:3u",
        "\u{1b}[101u",
        "\u{1b}[119;;119u",
        "\u{1b}[120u",
        "\u{1b}[127u",
        "\u{1b}[57441;2u",
        "\u{1b}[13u"
    ]));
    assert!(left(&["\u{1b}[55:47;2u", "new", "\u{1b}[13;1:1u"]));
    assert!(left(&["\u{1b}[0;;47:110:101:119u", "\u{1b}[13u"]));
    assert!(!left(&[
        "\u{1b}[47u",
        "new",
        "\u{1b}[13;1:3u",
        "\u{1b}[13;2u"
    ]));
    assert!(!left(&["/new", "\u{1b}[99;5u", "\u{1b}[13u"]));
    // Line breaks inside a paste belong to the message.
    assert!(!left(&[
        "\u{1b}[200~Explain:\n/new\r/clear\u{3}\n\u{1b}[201~",
        "\r"
    ]));
    assert!(left(&["\u{1b}[200~/new\n\u{1b}[201~", "\r"]));
    assert!(left(&["Explain:\n/new\r"]));
    assert!(!left(&["/clear"]));
    assert!(!left(&[
        "/rename Parser\r",
        "/compact\r",
        "see /clear\r",
        "\u{1b}[A\r"
    ]));
}
