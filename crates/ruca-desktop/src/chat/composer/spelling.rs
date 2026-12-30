//! Preserve the typed text and its Markdown styling. Split a text run only at word boundaries.
//! Limit work even when a large report is pasted. Never ask the dictionary about code blocks.
use eframe::egui::{self, Ui, text::LayoutJob};
use std::{
    hash::{Hash, Hasher},
    ops::Range,
    sync::Arc,
};
use unicode_segmentation::UnicodeSegmentation;

// The Markdown source is derived entirely from the text. Cache only byte
// ranges so idle repaints do no parsing and keep no extra copy of the draft.
#[derive(Clone, Copy)]
struct Draft<'a>(&'a str, &'a super::style::Source);

impl Hash for Draft<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

#[derive(Default)]
struct Prose;
impl egui::cache::ComputerMut<Draft<'_>, Arc<Vec<Range<usize>>>> for Prose {
    fn compute(&mut self, Draft(text, source): Draft<'_>) -> Arc<Vec<Range<usize>>> {
        let mut words = vec![];
        for line in super::lines::scan(text) {
            if line.fence.is_some()
                || line.text.starts_with("    ")
                || line.text.starts_with('\t')
                || line.text.trim_start().starts_with(['/', '$', '!'])
            {
                continue;
            }
            let mut offset = line.at;
            let mut inline = None;
            for token in line.text.split_inclusive(char::is_whitespace) {
                let at = offset;
                offset += token.len();
                let token = token.trim_end();
                // Also protect unfinished inline code while the user types.
                if token.contains('\x60') {
                    let mut rest = token;
                    while let Some((_, tail)) = rest.split_once('\x60') {
                        rest = tail.trim_start_matches('\x60');
                        let ticks = 1 + tail.len() - rest.len();
                        match inline {
                            Some(open) if open == ticks => inline = None,
                            None => inline = Some(ticks),
                            _ => {}
                        }
                    }
                    continue;
                }
                if inline.is_some()
                    || token
                        .trim_end_matches(['.', ':'])
                        .contains(['@', '/', '\\', '.', ':', '_', '=', '<', '>', '$'])
                {
                    continue;
                }
                for (i, word) in token.unicode_word_indices() {
                    if (2..=60).contains(&word.len())
                        && word.chars().all(char::is_alphabetic)
                        && !source.code_word(at + i)
                    {
                        words.push(at + i..at + i + word.len());
                        if words.len() == 128 {
                            return Arc::new(words);
                        }
                    }
                }
            }
        }
        Arc::new(words)
    }
}

#[cfg(any(test, target_os = "macos"))]
#[derive(Default)]
struct Check;
#[cfg(any(test, target_os = "macos"))]
impl egui::cache::ComputerMut<&str, bool> for Check {
    fn compute(&mut self, word: &str) -> bool {
        crate::text_menu::spelling::misspelled(word)
    }
}

pub(super) fn underline(ui: &Ui, job: &mut LayoutJob) {
    if !ui.is_enabled() || job.text.is_empty() || job.text.len() > 8192 {
        return;
    }
    let text = &job.text;
    let source = super::style::read(ui, text);
    let ranges = ui.memory_mut(|m| {
        m.caches
            .cache::<egui::cache::FrameCache<Arc<Vec<Range<usize>>>, Prose>>()
            .get(Draft(text, &source))
    });
    if ranges.is_empty() {
        return;
    }
    let words: Vec<_> = ranges.iter().map(|r| &text[r.clone()]).collect();
    #[cfg(any(test, target_os = "macos"))]
    let marks = ui.memory_mut(|m| {
        let cache = m.caches.cache::<egui::cache::FrameCache<bool, Check>>();
        words
            .iter()
            .map(|&word| cache.get(word))
            .collect::<Vec<_>>()
    });
    #[cfg(all(not(test), not(target_os = "macos")))]
    let marks = crate::text_menu::spelling::check(ui.ctx(), &words);
    let wrong: Vec<_> = ranges
        .iter()
        .zip(marks)
        .filter(|(_, wrong)| *wrong)
        .map(|(range, _)| range.clone())
        .collect();
    if wrong.is_empty() {
        return;
    }
    let mut words = wrong.iter().peekable();
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    for section in std::mem::take(&mut job.sections) {
        let range = section.byte_range.clone();
        while words.peek().is_some_and(|w| w.end <= range.start) {
            words.next();
        }
        let mut rest = section;
        if rest.format.font_id != font {
            while let Some(word) = words.peek().filter(|w| w.end <= range.end) {
                if word.start >= rest.byte_range.start {
                    if rest.byte_range.start < word.start {
                        let mut prefix = rest.clone();
                        prefix.byte_range.end = word.start;
                        job.sections.push(prefix);
                        rest.leading_space = 0.;
                    }
                    let mut marked = rest.clone();
                    marked.byte_range = (*word).clone();
                    marked.format.underline = egui::Stroke::new(1., ui.visuals().error_fg_color);
                    job.sections.push(marked);
                    rest.byte_range.start = word.end;
                    rest.leading_space = 0.;
                }
                words.next();
            }
        }
        if !rest.byte_range.is_empty() {
            job.sections.push(rest);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_word_is_checked_only_after_ime_commit_and_with_the_setting_on() {
        use crate::{
            chat::{behavior, composer},
            text_menu::spelling::checked_words,
        };
        use egui::{
            Event,
            ImeEvent::{Commit, Disabled, Enabled, Preedit},
        };
        drop(checked_words());
        let id = egui::Id::new("check-composition");
        let mut h = egui_kittest::Harness::new_ui_state(
            move |ui, text: &mut String| {
                let ime = composer::composing(ui, id);
                composer::show(ui, id, text, true, composer::Field::QueueEdit, ime, true);
            },
            "Draft ".to_owned(),
        );
        h.ctx.memory_mut(|m| m.request_focus(id));
        h.run_steps(3);
        assert!(checked_words().is_empty());
        behavior::begin_frame(
            &h.ctx,
            behavior::Behavior {
                spelling: true,
                ..Default::default()
            },
        );
        h.run_steps(3);
        assert_eq!(checked_words(), ["Draft"]);
        h.input_mut()
            .events
            .extend([Enabled, Preedit("wrld".into())].map(Event::Ime));
        h.run_steps(2);
        assert!(checked_words().is_empty());
        h.input_mut()
            .events
            .extend([Commit("wrld".into()), Disabled].map(Event::Ime));
        h.run_steps(3);
        assert_eq!(h.state(), "Draft wrld");
        assert!(checked_words().iter().any(|word| word == "wrld"));
    }

    #[test]
    fn disabled_fields_and_large_pastes_do_not_query_spelling() {
        use crate::text_menu::spelling::checked_words;
        drop(checked_words());
        let mut h = egui_kittest::Harness::new_ui(|ui| {
            let job = |text: String| {
                LayoutJob::simple(
                    text,
                    egui::TextStyle::Body.resolve(ui.style()),
                    ui.visuals().text_color(),
                    300.,
                )
            };
            let mut long = job("wrld ".repeat(1700));
            let mut short = job("wrld".into());
            underline(ui, &mut long);
            ui.add_enabled_ui(false, |ui| underline(ui, &mut short));
        });
        h.run_steps(2);
        assert!(checked_words().is_empty());
    }

    #[test]
    fn only_prose_reaches_the_checker_even_in_unfinished_markdown() {
        use egui::cache::ComputerMut;
        let mut h = egui_kittest::Harness::new_ui(|ui| {
            let text = "안녕하세요 wrld. \x60wrld inline\x60\n/review wrld\n$skill wrld\n!run wrld\n\
                wrld@example.org @wrld wrld.rs src/wrld https://example.org/wrld\n\
                \x60unfinished wrld\n~~~text\nwrld";
            let source = super::super::style::read(ui, text);
            let ranges = Prose.compute(Draft(text, &source));
            let words: Vec<_> = ranges.iter().map(|r| &text[r.clone()]).collect();
            assert_eq!(words, ["안녕하세요", "wrld"]);
            let repeated = "wrld ".repeat(512);
            let source = super::super::style::read(ui, &repeated);
            assert_eq!(Prose.compute(Draft(&repeated, &source)).len(), 128);
        });
        h.run_steps(2);
    }

    #[test]
    fn misspellings_are_marked_without_editing_the_text_or_styling_code() {
        let mut h = egui_kittest::Harness::new_ui(|ui| {
            let text = "안녕하세요 wrld \x60wrld\x60\n\n~~~txt\nwrld\n~~~";
            let mut job = LayoutJob::simple(
                text.into(),
                egui::TextStyle::Body.resolve(ui.style()),
                ui.visuals().text_color(),
                300.,
            );
            underline(ui, &mut job);
            let marked: Vec<_> = job
                .sections
                .iter()
                .filter(|s| s.format.underline.width > 0.)
                .map(|s| &job.text[s.byte_range.clone()])
                .collect();
            assert_eq!(marked, ["wrld"]);
            let exact: String = job
                .sections
                .iter()
                .map(|s| &job.text[s.byte_range.clone()])
                .collect();
            assert_eq!(exact, text);
        });
        h.run_steps(2);
    }
}
