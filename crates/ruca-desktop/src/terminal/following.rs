//! How the window keeps up with its terminals. The reader wakes it when one of them has something
//! new, and what they print goes through their emulators in parts that a frame has room for. A
//! frame is asked for in advance only when what a terminal shows ends by itself.

use super::{Terminal, WORKING};
use crate::{
    Desktop,
    status_bar::in_sight,
    terminal_session::{IN_VIEW, OUT_OF_VIEW},
};
use eframe::egui;
use std::time::{Duration, Instant};

const SECOND: Duration = Duration::from_secs(1);

impl Terminal {
    /// Drawn when the window last was, it has been in view since, however long that is.
    pub(crate) fn still_seen(&mut self, ctx: &egui::Context) {
        if self.session.in_view(ctx) {
            self.look(ctx);
        }
    }

    /// When it has to be looked at though nothing came: it counts as working no more, or its
    /// conversation may have a new title.
    fn next_look(&self) -> Option<Instant> {
        if self.ended {
            return None;
        }
        let printed = self.session.output_at;
        let quiet = printed.filter(|_| self.working).map(|at| at + WORKING);
        let rest = self.reported.lapses(printed).or(quiet);
        let title = self.session_title.as_ref().and_then(|f| f.next(printed?));
        rest.into_iter().chain(title).min()
    }
}

impl Desktop {
    fn terminals(&self) -> impl Iterator<Item = &Terminal> {
        self.benches
            .values()
            .flat_map(|tabs| tabs.terminals())
            .flat_map(|split| split.leaves())
    }

    /// Has every terminal followed by the reader, and shares out what this frame takes in. Tells
    /// whether they need a look now, and whether something was written about the chats.
    pub(crate) fn follow_terminals(&mut self, ctx: &egui::Context) -> (bool, bool) {
        let Some(reader) = self.reader.clone() else {
            return (false, false);
        };
        reader.start(ctx, &self.sessions);
        reader.sighted(in_sight(ctx));
        let behind = self.terminals().filter(|t| t.session.behind());
        let (shown, away): (Vec<_>, Vec<_>) = behind.partition(|t| t.session.in_view(ctx));
        let shown = IN_VIEW / shown.len().max(1) as u32;
        let away = OUT_OF_VIEW / away.len().max(1) as u32;
        let tabs = self.benches.values_mut();
        for split in tabs.flat_map(|tabs| tabs.terminals_mut()) {
            let here = split.leaves_mut().into_iter().filter(|t| !t.is_opening());
            for terminal in here {
                let session = &mut terminal.session;
                session.follow(&reader);
                session.time = if session.in_view(ctx) { shown } else { away };
            }
        }
        (reader.take_came(), reader.take_chats())
    }

    /// After a look at all terminals: when the next one is due if nothing comes before.
    pub(crate) fn rest_terminals(&self, ctx: &egui::Context) {
        let Some(reader) = &self.reader else {
            if self.sessions_live {
                ctx.request_repaint_after(SECOND);
            }
            return;
        };
        if self
            .terminals()
            .any(|t| t.session.behind() && !t.session.in_view(ctx))
        {
            reader.look_again();
            ctx.request_repaint();
        }
        if let Some(at) = self.terminals().filter_map(Terminal::next_look).min() {
            let rest = at.saturating_duration_since(Instant::now());
            ctx.request_repaint_after(rest.max(SECOND));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Tab, split::Split, tabs::Tabs, terminal_owners::tests::Running, terminal_session::READS,
    };
    use egui_kittest::Harness;
    use std::io;

    type Window = Harness<'static, Desktop>;

    /// A window with one shell in it, as the user has it.
    fn window(root: &std::path::Path) -> io::Result<(Window, Running)> {
        let project = root.join("project");
        std::fs::create_dir(&project)?;
        let store = ruca_workspace::Store::new(root.join("state"));
        store.add(&project)?;
        let mut app = Desktop::new(store)?;
        app.sidebar_open = false;
        app.right_sidebar_open = false;
        app.settings.status_hidden = vec!["resources".into(), "ports".into()];
        app.settings.cursor_blink = false;
        app.reader = Some(Default::default());
        let path = app.workspace.clone().unwrap();
        let running = Running::start(&app, &path)?;
        let pane = Terminal::attach(app.sessions.open(running.id)?)?;
        let tab = Tab::Terminal(Split::Leaf(pane));
        app.benches.insert(path, Tabs::new(vec![tab], 0));
        let h = Harness::builder()
            .with_size(egui::vec2(1000.0, 700.0))
            .build_state(|ctx, app: &mut Desktop| app.show(ctx), app);
        crate::configure_style(&h.ctx);
        Ok((h, running))
    }

    fn screen(h: &Window) -> String {
        let pane = h.state().terminals().next().unwrap();
        pane.session.with_screen(|screen| screen.contents())
    }

    fn asks_for(h: &Window) -> Duration {
        h.output().viewport_output[&egui::ViewportId::ROOT].repaint_delay
    }

    /// What the session wrote and the window shows of it, and what asked for its last frames.
    fn stands(h: &Window) -> String {
        let pane = h.state().terminals().next().unwrap();
        let written = pane.session.with(|session| session.transcript());
        let written = written.map(|text| String::from_utf8_lossy(&text).into_owned());
        format!(
            "written {written:?}, shown {:?}, more to come: {}, error {:?}, next frame in {:?}, asked for by {:?}",
            screen(h),
            pane.session.behind(),
            pane.error,
            asks_for(h),
            h.ctx.repaint_causes()
        )
    }

    /// Draws a frame only when one is asked for right now, as the window does.
    fn until(h: &mut Window, done: impl Fn(&Window) -> bool) {
        let limit = Instant::now() + Duration::from_secs(60);
        while !done(h) {
            assert!(Instant::now() < limit, "{}", stands(h));
            if h.ctx.has_requested_repaint() {
                h.step();
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Until no frame is owed any more: the state is saved, and every terminal was looked at.
    fn rest(h: &mut Window) {
        let limit = Instant::now() + Duration::from_secs(60);
        while asks_for(h) <= SECOND {
            let causes = h.ctx.repaint_causes();
            assert!(Instant::now() < limit, "It never rests: {causes:?}");
            std::thread::sleep(asks_for(h));
            let began = Instant::now();
            h.step();
            let looked = h.state().polled_at >= began;
            assert!(looked || asks_for(h) <= SECOND, "A look is still owed.");
        }
    }

    #[test]
    fn a_change_right_after_a_save_is_saved_though_nothing_else_happens() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let (mut h, _running) = window(temp.path())?;
        rest(&mut h);
        let app = h.state_mut();
        (app.saved_at, app.polled_at) = (Instant::now(), Instant::now());
        app.settings.show_whitespace = !app.settings.show_whitespace;
        let now = app.settings.show_whitespace;
        h.step();
        rest(&mut h);
        assert_eq!(h.state().saved.settings.show_whitespace, now);
        Ok(())
    }

    #[test]
    fn a_window_at_rest_still_wakes_for_the_automations_that_are_due() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let (mut h, _running) = window(temp.path())?;
        // The end of the last look at them brought a frame, and other news brings more.
        h.state_mut().dispatched_at = Some(Instant::now());
        rest(&mut h);
        assert!(asks_for(&h) <= Duration::from_secs(30));
        Ok(())
    }

    #[test]
    fn a_window_rests_beside_a_quiet_terminal_and_shows_its_output_at_once() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let (mut h, running) = window(temp.path())?;
        rest(&mut h);
        READS.set(0);
        // At once, as for the worker: the reader must not find the new revision without its output.
        let print = |text: &str| {
            running
                .db
                .execute_batch(&format!(
                    "BEGIN;
                     UPDATE session SET position=position+length('{text}'),revision=revision+1;
                     INSERT INTO output SELECT position,CAST('{text}' AS BLOB) FROM session;
                     COMMIT"
                ))
                .unwrap();
        };
        print("hello");
        until(&mut h, |h| screen(h) == "hello");
        // Out of view it is not drawn, and still heard.
        let app = h.state_mut();
        let path = app.workspace.clone().unwrap();
        let tabs = app.benches.get_mut(&path).unwrap();
        tabs.list.push(Tab::Graph);
        tabs.focus(1);
        h.run_steps(3);
        print(" and a bell\u{7}");
        until(&mut h, |h| h.state().terminals().next().unwrap().rung);
        assert_eq!(screen(&h), "hello and a bell");
        assert_eq!(READS.get(), 0, "The frames read no session.");
        Ok(())
    }
}
