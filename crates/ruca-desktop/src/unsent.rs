//! Text that was written and not sent or saved. It lives in the window's memory only, so quitting
//! asks before it is gone.
mod places;

use crate::{Desktop, controls, egui, navigation::Navigation};
use std::sync::{Arc, Mutex, PoisonError};

/// What the pages of one pull request or issue keep of it between frames.
pub(crate) trait Unsent {
    /// Adds where there is some. `page` is the address of the page.
    fn unsent(&self, page: &str, places: &mut Vec<String>);
}

type Kept = Vec<(String, Arc<Mutex<dyn Unsent + Send>>)>;

fn list() -> egui::Id {
    egui::Id::new("unsent-github-text")
}

/// What the window's memory has under `id` for a page.
pub(crate) fn kept<T: Unsent + Default + Send + 'static>(
    ctx: &egui::Context,
    id: egui::Id,
    page: &str,
) -> Arc<Mutex<T>> {
    ctx.data_mut(|data| {
        if let Some(kept) = data.get_temp::<Arc<Mutex<T>>>(id) {
            return kept;
        }
        let kept = Arc::<Mutex<T>>::default();
        data.insert_temp(id, kept.clone());
        data.get_temp_mut_or_default::<Kept>(list())
            .push((page.to_owned(), kept.clone()));
        kept
    })
}

/// Where the window's memory has text that was not sent.
pub(crate) fn remembered(ctx: &egui::Context) -> Vec<String> {
    let mut places = vec![];
    let kept = ctx.data(|data| data.get_temp::<Kept>(list()));
    for (page, kept) in kept.unwrap_or_default() {
        let kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
        kept.unsent(&page, &mut places);
    }
    places
}

/// The place of something new, which has no address yet.
pub(crate) fn titled(what: &str, title: &str) -> String {
    let mut title = title.trim();
    if title.is_empty() {
        return what.to_owned();
    }
    let mut more = "";
    if let Some((end, _)) = title.char_indices().nth(80) {
        (title, more) = (title[..end].trim_end(), "…");
    }
    format!("{what}: {title}{more}")
}

impl Desktop {
    /// Where there is text that would be gone, and what GitHub did not confirm to have.
    fn unsent_places(&self, ctx: &egui::Context) -> Vec<String> {
        let mut places = remembered(ctx);
        self.tasks.unsent(&mut places);
        self.project_tasks.unsent(&mut places);
        self.review.unsent(&mut places);
        self.unsent_here(&mut places);
        places.sort();
        places.dedup();
        places
    }

    /// Has the drafts written before anybody is asked about them, once for each time Ruca is to end.
    pub(crate) fn save_boxes(&mut self) {
        if self.boxes_lose() {
            self.chat_text.settle();
        }
    }

    /// The question comes where a form would be. The form is back if Ruca stays.
    pub(crate) fn put_form_aside(&mut self) {
        self.form_aside = self.form.take().or(self.form_aside.take());
    }

    /// Whether `nav` ends this process, and that loses text the user did not let go of yet.
    pub(crate) fn loses_unsent(&self, ctx: &egui::Context, nav: &Navigation) -> bool {
        self.ends(nav) && !self.unsent_let_go && !self.unsent_places(ctx).is_empty()
    }

    /// Asks about it. None while the question is open.
    pub(crate) fn ask_about_unsent(&self, ctx: &egui::Context) -> Option<controls::Answer> {
        const SHOWN: usize = 8;
        let places = self.unsent_places(ctx);
        let mut body = "This was not sent or saved yet, or Ruca has not seen an answer to it. \
             It is gone when Ruca ends.\n"
            .to_owned();
        for place in places.iter().take(SHOWN) {
            body += &format!("\n{place}");
        }
        if places.len() > SHOWN {
            body += &format!("\n{} more", places.len() - SHOWN);
        }
        let action = match self.next {
            Some(Navigation::Close | Navigation::Quit | Navigation::QuitAll(_)) => "Quit Anyway",
            _ => "Restart Anyway",
        };
        controls::confirm_always(ctx, "unsent-text", "Unsent Text", &body, action)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::pulls::Pulls;
    use egui_kittest::{Harness, kittest::Queryable};
    use std::{io, path::Path};

    #[derive(Default)]
    struct Text(bool);

    impl Unsent for Text {
        fn unsent(&self, page: &str, places: &mut Vec<String>) {
            if self.0 {
                places.push(page.to_owned());
            }
        }
    }

    /// What the user is asked about if Ruca were to end now.
    pub(crate) fn asked(h: &Harness<'_, Desktop>) -> Vec<String> {
        h.state().unsent_places(&h.ctx)
    }

    /// Whether the window stays open.
    pub(crate) fn close(h: &mut Harness<'_, Desktop>) -> bool {
        let viewports = &mut h.input_mut().viewports;
        let window = viewports.entry(egui::ViewportId::ROOT).or_default();
        window.events.push(egui::ViewportEvent::Close);
        h.run_steps(1);
        h.output().viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose)
    }

    #[test]
    fn a_title_that_is_cut_says_so() {
        let whole = "\u{d55c}".repeat(80);
        assert_eq!(titled("Bot", &whole), format!("Bot: {whole}"));
        let more = format!(" {whole}\u{d55c} ");
        assert_eq!(titled("Bot", &more), format!("Bot: {whole}\u{2026}"));
        assert_eq!(titled("Bot", "  "), "Bot");
    }

    #[test]
    fn quitting_with_unsent_github_text_asks_until_the_user_lets_go_of_it() -> io::Result<()> {
        const QUESTION: &str = "Unsent Text";
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        #[cfg(target_os = "macos")]
        {
            h.state_mut().window_close = crate::lifecycle::WindowClose::Exit;
        }
        let page = "https://github.com/owner/repo/pull/7";
        let text = kept::<Text>(&h.ctx, egui::Id::new("reply"), page);
        assert!(!close(&mut h), "nothing is lost");

        text.lock().unwrap().0 = true;
        h.state_mut().tasks =
            crate::issues::Tasks::drafting(Pulls::drafting(Path::new("web"), "My change"));
        for next in [None, Some(Navigation::Restart), Some(Navigation::Quit)] {
            if next.is_some() {
                h.state_mut().next = next;
            } else {
                assert!(close(&mut h));
            }
            h.run_steps(3);
            h.get_by_label(QUESTION);
            let body = |text: &str| h.query_all_by_label_contains(text).count();
            assert!(body(page) == 1 && body("New pull request: My change") == 1);
            h.get_by_label("Cancel").click();
            h.run_steps(3);
            assert!(h.query_by_label(QUESTION).is_none() && h.state().next.is_none());
            assert_eq!(h.state().unsent_places(&h.ctx).len(), 2);
        }

        // Letting go of it holds for this one time, and other questions still come.
        let app = h.state_mut();
        app.explorer.as_mut().unwrap().preview("notes".into())?;
        app.explorer.as_mut().unwrap().documents[0].text = "unfinished".into();
        for answer in ["Cancel", "Don't Save"] {
            assert!(close(&mut h));
            h.run_steps(3);
            assert!(h.query_by_label("Unsaved Changes").is_none());
            h.get_by_label("Quit Anyway").click();
            h.run_steps(4);
            h.get_by_label("Unsaved Changes");
            h.get_by_label(answer).click();
            h.run_steps(1);
            // At once, as the request of the window comes back in the next frame. This one is laid
            // out twice.
            while answer != "Cancel" && h.state().next.is_some() {
                h.ctx.request_discard("test");
                h.run_steps(1);
            }
            if answer == "Cancel" {
                h.run_steps(3);
                assert!(h.state().next.is_none());
            }
        }
        assert!(!close(&mut h));
        Ok(())
    }

    #[test]
    fn quitting_that_ended_at_the_name_of_a_note_asks_again() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        #[cfg(target_os = "macos")]
        {
            h.state_mut().window_close = crate::lifecycle::WindowClose::Exit;
        }
        let text = kept::<Text>(&h.ctx, egui::Id::new("reply"), "page");
        text.lock().unwrap().0 = true;
        let app = h.state_mut();
        let workspace = app.workspace.clone().unwrap();
        app.new_markdown_in_group(&workspace, false);
        h.run_steps(3);
        let explorer = h.state_mut().explorer.as_mut().unwrap();
        explorer.documents[explorer.active].text = "unfinished".into();
        assert!(close(&mut h));
        h.run_steps(3);
        h.get_by_label("Quit Anyway").click();
        h.run_steps(4);
        h.get_by_label("Unsaved Changes");
        h.get_all_by_label("Save").last().unwrap().click();
        h.run_steps(4);
        h.get_by_label("Save as");
        h.get_by_label("Cancel").click();
        h.run_steps(3);
        assert!(h.state().next.is_none());
        assert!(close(&mut h));
        h.run_steps(3);
        h.get_by_label("Unsent Text");
        Ok(())
    }

    /// A row in a Modal takes one pointer event in each pass, not a whole click.
    fn press(h: &mut Harness<'_, Desktop>, label: &str) {
        let pos = h.get_by_label(label).rect().center();
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Default::default(),
            });
            h.run_steps(1);
        }
    }

    #[test]
    fn an_open_dialog_with_words_stays_below_the_one_question() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        #[cfg(target_os = "macos")]
        {
            h.state_mut().window_close = crate::lifecycle::WindowClose::Exit;
        }
        let command = crate::state::QuickCommand {
            label: "Say hi".into(),
            text: "echo hi".into(),
            ..Default::default()
        };
        h.state_mut().quick_edit = Some((None, command));
        h.run_steps(3);
        assert!(close(&mut h));
        h.run_steps(3);
        h.get_by_label_contains("Quick command: Say hi");
        press(&mut h, "Quit Anyway");
        h.run_steps(1);
        assert!(h.state().next.is_none(), "it goes on to the end");
        assert!(!close(&mut h));
        assert!(h.state().quick_edit.is_some());
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn hiding_the_window_in_the_dock_asks_nothing_and_command_q_does() -> io::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut h = crate::tests::window(temp.path())?;
        h.state_mut().window_close = crate::lifecycle::WindowClose::Dock;
        let text = kept::<Text>(&h.ctx, egui::Id::new("reply"), "page");
        text.lock().unwrap().0 = true;
        // It is cancelled to hide the window.
        assert!(close(&mut h));
        assert!(h.state().next.is_none());
        assert!(h.state().window_close == crate::lifecycle::WindowClose::Hide);
        // Command-Q ends the process, so the system has to wait for the question.
        assert!(h.state().asks_before_quit(&h.ctx));
        text.lock().unwrap().0 = false;
        assert!(!h.state().asks_before_quit(&h.ctx));
        Ok(())
    }
}
