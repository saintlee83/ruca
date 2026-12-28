use super::{
    super::{
        Action, Browser, Told,
        dialogs::{Asked, Kind},
        embedded_tests::{Window, page},
        preview,
    },
    AFTER,
};
use crate::tests::window;
use eframe::egui;
use egui_kittest::kittest::{NodeT, Queryable};
use ruca_sessions::Uuid;
use std::{io, path::PathBuf, sync::mpsc::Sender, time::Duration};

const HOME: &str = "https://example.org/home";
const APP: &str = "http://localhost:3000/app";
const WAITING: &str = "Still waiting for localhost:3000…";

struct Slow {
    h: Window,
    path: PathBuf,
    id: Uuid,
    told: Sender<Told>,
    _root: tempfile::TempDir,
}

impl Slow {
    /// A tab at a page, from which the user is on the way to one that does not answer.
    fn new() -> io::Result<Self> {
        let root = tempfile::tempdir()?;
        let mut h = window(root.path())?;
        let (path, id, told) = page(&mut h, HOME);
        let mut slow = Self {
            h,
            path,
            id,
            told,
            _root: root,
        };
        slow.tell(provisional(APP, false));
        Ok(slow)
    }

    fn tell(&mut self, event: Told) {
        self.told.send(event).unwrap();
        self.h.run_steps(3);
    }

    fn browser(&mut self) -> &mut Browser {
        let tabs = self.h.state_mut().benches.get_mut(&self.path).unwrap();
        tabs.browser_pages.open.get_mut(&self.id).unwrap()
    }

    fn pass(&mut self, time: Duration) {
        self.browser().pending.as_mut().unwrap().since -= time;
        self.h.run_steps(3);
    }

    fn says(&self, text: &str) -> bool {
        self.h.query_all_by_label(text).next().is_some()
    }

    fn quiet(&self) -> bool {
        self.h.query_by_label_contains("Still waiting").is_none()
    }

    /// Presses a button of the notice. The toolbar has a Stop as well, above it.
    fn choose(&mut self, label: &str) {
        self.h
            .get_all_by_label(label)
            .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
            .unwrap()
            .click();
        self.h.run_steps(3);
    }
}

fn provisional(url: &str, form: bool) -> Told {
    Told::Provisional(Some(url.into()), form)
}

fn failed(url: Option<&str>, domain: &str, code: isize, shown: Option<&str>) -> Told {
    Told::Failed {
        url: url.map(Into::into),
        domain: domain.into(),
        code,
        shown: shown.map(Into::into),
    }
}

#[test]
fn a_page_that_does_not_answer_is_named_in_the_strip_below_it_and_nothing_else_changes()
-> io::Result<()> {
    let mut slow = Slow::new()?;
    slow.pass(AFTER - Duration::from_secs(4));
    assert!(slow.quiet());
    let place = slow.browser().page.place.unwrap();
    let address = slow.browser().saved_address().map(str::to_owned);
    let focus = slow.h.ctx.memory(|m| m.focused());
    slow.pass(AFTER);
    let notice = slow.h.get_by_label(WAITING);
    assert_eq!(
        notice.accesskit_node().role(),
        egui::accesskit::Role::Status
    );
    assert!(notice.rect().top() >= place.bottom());
    assert_eq!(slow.browser().page.place, Some(place));
    assert_eq!(slow.browser().saved_address(), address.as_deref());
    assert_eq!(slow.h.ctx.memory(|m| m.focused()), focus);
    // Out of view it says nothing, and back in view it is there at once.
    let tabs = |slow: &mut Slow, at| {
        let path = slow.path.clone();
        let tabs = slow.h.state_mut().benches.get_mut(&path).unwrap();
        let front = tabs.front;
        tabs.focus(at);
        slow.h.run_steps(3);
        front
    };
    let front = tabs(&mut slow, 0);
    assert!(slow.quiet());
    tabs(&mut slow, front);
    assert!(slow.says(WAITING));
    slow.tell(Told::Started(APP.into()));
    assert!(slow.quiet());
    Ok(())
}

#[test]
fn a_loading_line_that_stands_still_has_the_notice_come_all_the_same() -> io::Result<()> {
    let mut slow = Slow::new()?;
    slow.pass(Duration::from_secs(2));
    // Nothing else is in this window to ask for a frame.
    let ctx = egui::Context::default();
    let mut wait = Duration::MAX;
    for _ in 0..3 {
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                assert!(!slow.browser().slow_notice(ui, ui.max_rect()));
            });
        });
        wait = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
    }
    assert!(wait <= AFTER - Duration::from_secs(2), "{wait:?}");
    Ok(())
}

#[test]
fn the_notice_goes_however_the_wait_ends() -> io::Result<()> {
    let web = "NSURLErrorDomain";
    for end in [
        Told::Started(APP.into()),
        // The page goes on loading after it answered.
        Told::Finished(APP.into()),
        // A download, or an answer without a page.
        failed(None, "WebKitErrorDomain", 102, Some(HOME)),
        failed(None, web, -999, Some(HOME)),
        failed(Some(APP), web, -1009, None),
        failed(Some("https://user:secret@example.org/"), web, -1001, None),
        Told::Crashed,
    ] {
        let mut slow = Slow::new()?;
        slow.pass(AFTER);
        assert!(slow.says(WAITING));
        slow.tell(end);
        assert!(slow.quiet());
        assert!(slow.browser().pending.is_none());
    }
    let mut slow = Slow::new()?;
    slow.pass(AFTER);
    slow.browser().end();
    assert!(slow.browser().pending.is_none());
    Ok(())
}

#[test]
fn a_redirect_names_the_next_server_and_a_new_page_waits_anew() -> io::Result<()> {
    let mut slow = Slow::new()?;
    slow.pass(AFTER);
    slow.tell(Told::Redirected(
        Some("https://login.example.org/".into()),
        false,
    ));
    assert!(slow.says("Still waiting for login.example.org…"));
    slow.tell(provisional(APP, false));
    assert!(slow.quiet());
    Ok(())
}

#[test]
fn a_page_that_waits_for_the_user_or_comes_from_ruca_is_not_a_slow_server() -> io::Result<()> {
    let mut slow = Slow::new()?;
    let asked = Asked::new(Kind::Alert, None, "Leave?", "", |_| ());
    let dialogs = &mut slow.browser().page.dialogs;
    dialogs.stay();
    dialogs.ask(asked);
    assert!(dialogs.waiting());
    slow.pass(AFTER);
    assert!(slow.quiet());
    slow.browser().page.dialogs.leave();
    slow.h.run_steps(3);
    // The host gets its full time after the answer.
    assert!(slow.quiet());

    let mut slow = Slow::new()?;
    let root = slow.path.clone();
    slow.browser().local_root = Some(preview::Root::open(&root)?);
    slow.tell(provisional("ruca-file://workspace/a.html", false));
    slow.pass(AFTER);
    assert!(slow.quiet());
    Ok(())
}

#[test]
fn retry_asks_for_the_page_again_but_never_sends_a_form() -> io::Result<()> {
    let mut slow = Slow::new()?;
    slow.pass(AFTER);
    slow.choose("Retry");
    assert!(slow.quiet());
    let wanted = slow.browser().page.wanted.take();
    assert_eq!(wanted.as_ref().map(url::Url::as_str), Some(APP));

    slow.tell(provisional(APP, true));
    slow.pass(AFTER);
    assert!(slow.says("Still waiting for localhost:3000 to answer the form…"));
    assert!(!slow.says("Retry"));
    assert!(slow.says("Stop"));
    // The server took the form and sent the browser on to a page.
    slow.tell(Told::Redirected(Some(APP.into()), false));
    assert!(slow.says(WAITING));
    assert!(slow.says("Retry"));
    Ok(())
}

#[test]
fn stop_leaves_the_page_that_was_there_in_use() -> io::Result<()> {
    let mut slow = Slow::new()?;
    slow.pass(AFTER);
    slow.choose("Stop");
    assert!(slow.quiet());
    slow.tell(failed(None, "NSURLErrorDomain", -999, Some(HOME)));
    assert!(slow.quiet());
    let browser = slow.browser();
    assert!(!browser.loading && browser.failure.is_none() && browser.page.wanted.is_none());
    assert_eq!(browser.saved_address(), Some(HOME));
    assert_eq!(browser.url, HOME);
    let heard = |browser: &mut Browser| {
        let asked = Asked::new(Kind::Alert, None, "Still here", "", |_| ());
        browser.page.dialogs.ask(asked);
        browser.page.dialogs.waiting()
    };
    assert!(heard(browser));
    // So does a page that came and goes on loading.
    let mut slow = Slow::new()?;
    slow.tell(Told::Started(APP.into()));
    let ctx = slow.h.ctx.clone();
    slow.browser().apply(&ctx, Action::Stop);
    assert!(heard(slow.browser()));
    Ok(())
}

#[test]
fn a_short_or_narrow_pane_keeps_the_buttons_in_reach() -> io::Result<()> {
    let mut slow = Slow::new()?;
    slow.pass(AFTER);
    slow.tell(Told::Redirected(
        Some(format!("https://{}example.org/", "long.".repeat(40))),
        false,
    ));
    let strip = slow.browser().page.place.unwrap();
    for label in ["Stop", "Retry"] {
        let button = slow
            .h
            .get_all_by_label(label)
            .max_by(|a, b| a.rect().top().total_cmp(&b.rect().top()))
            .unwrap()
            .rect();
        assert!(button.right() <= strip.right(), "{button:?} {strip:?}");
        assert!(button.top() >= strip.bottom());
    }
    Ok(())
}
