use super::*;

#[test]
fn changing_audio_never_changes_capture_permissions() {
    for before in 0..16 {
        for on in [false, true] {
            let now = audio_bit(before, on);
            assert_eq!(before & !1, now & !1);
            assert_eq!(now & 1 != 0, on);
        }
    }
}

#[test]
fn unavailable_windows_never_claim_they_are_muted() {
    let mut browser = Browser::default();
    assert!(browser.muted().is_none());
    let (_hold, ended) = mpsc::channel();
    let (send, rx) = mpsc::sync_channel(4);
    let link = Arc::new(Link {
        send,
        view: Mutex::default(),
    });
    browser.windows.push(Window {
        ended,
        link: link.clone(),
    });
    let ctx = egui::Context::default();
    assert!(browser.muted().is_none());
    link.view.lock().unwrap().muted = Some(false);
    browser.mute(&ctx, true);
    assert!(matches!(
        rx.try_recv(),
        Ok(Line::Change(Change::Audio(true)))
    ));
    assert_eq!(browser.muted(), Some(false));
    link.view.lock().unwrap().muted = Some(true);
    assert_eq!(browser.muted(), Some(true));
}

#[test]
fn a_title_change_does_not_feed_back_into_the_zoom_queue() {
    let (send, rx) = mpsc::sync_channel(4);
    let link = Link {
        send,
        view: Mutex::default(),
    };
    let ctx = egui::Context::default();
    let report = |title: &str, loaded| {
        let view = View {
            site: Some("one.example".into()),
            title: Some(title.into()),
            loaded,
            muted: Some(false),
        };
        link.heard(&ctx, &serde_json::to_vec(&view).unwrap());
    };
    report("Page", true);
    assert!(
        matches!(rx.try_recv(),Ok(Line::Change(Change::Scale(host,100,false))) if host=="one.example")
    );
    report("Renamed", false);
    assert!(rx.try_recv().is_err());
    report("Reloaded", true);
    assert!(matches!(
        rx.try_recv(),
        Ok(Line::Change(Change::Scale(_, 100, false)))
    ));
}

#[test]
fn a_late_reply_cannot_allow_another_download() {
    let (tx, pending) = mpsc::channel();
    let answers = Answers {
        pending,
        lost: true.into(),
    };
    tx.send(()).unwrap();
    assert!((&answers).read_exact(&mut [0]).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn a_crash_keeps_the_tabs_audio_choice_but_closing_forgets_it() {
    let mut browser = Browser::default();
    browser.page.muted = true;
    browser.crashed();
    assert!(browser.page.muted);
    browser.end();
    assert!(!browser.page.muted);
}

#[test]
fn a_preview_name_cannot_become_a_window_command() -> io::Result<()> {
    let url = address("https://example.org/space%20here?view=2")?;
    let mut lines = opening(&url, None)?;
    lines.push_str("{\"Audio\":true}\n");
    let mut input = lines.as_bytes();
    let (address, folder) = read_opening(&mut input)?;
    assert_eq!(address, url.as_str());
    assert!(folder.is_none());
    assert_eq!(input, b"{\"Audio\":true}\n");
    for bad in ["folder\nline", "folder\rline"] {
        assert!(opening(&url, Some(std::path::Path::new(bad))).is_err());
    }
    let incomplete = b"https://example.org/\nfolder";
    assert!(read_opening(&incomplete[..]).is_err());
    Ok(())
}

#[test]
fn a_one_line_browser_launch_opens_only_a_complete_web_address() -> io::Result<()> {
    for path in ["preview", "slow"] {
        let url = format!("http://127.0.0.1:8123/{path}");
        for ending in ["\n", "\r\n", "\n\n"] {
            let input = format!("{url}{ending}");
            let (web, folder) = read_opening(input.as_bytes())?;
            assert_eq!(web, url);
            assert!(folder.is_none());
        }
    }
    for bad in [
        "",
        "\n",
        "http://127.0.0.1:8123/preview",
        "http://example.net/\nincomplete",
        "file:///notes.md\n",
        "ruca-file://workspace/page.html\n",
        "https://name:password@example.org/\n",
    ] {
        assert!(read_opening(bad.as_bytes()).is_err(), "{bad:?}");
    }
    let mut local = &b"ruca-file://workspace/a.html\n/folder\n{\"Audio\":true}\n"[..];
    assert_eq!(read_opening(&mut local)?.1.as_deref(), Some("/folder"));
    assert_eq!(local, b"{\"Audio\":true}\n");
    Ok(())
}
