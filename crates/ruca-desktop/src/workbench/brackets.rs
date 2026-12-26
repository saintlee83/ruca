//! Match brackets in the source editor with the keyboard. The active layout
//! supplies an immutable snapshot, including unsaved edits and Find replacements.
mod index;
mod lex;

use super::{Path, egui};
use egui::{
    Context, Event, Id, Key, Modifiers, Ui,
    text::{CCursor, CCursorRange, LayoutJob},
    text_edit::TextEditOutput,
};
use index::Index;
use lex::Syntax;
use std::sync::{Arc, OnceLock, Weak};

/// Whether what is typed at a byte of the text is code, not part of a string or a comment.
/// Nobody knows in other languages, nor in a text too large to be read again for one key.
pub(super) fn is_code(path: &Path, text: &str, at: usize) -> Option<bool> {
    let syntax = Syntax::for_file(path);
    if syntax == Syntax::Plain || text.len() > super::HIGHLIGHT_LIMIT {
        return None;
    }
    let place = text[..at].chars().count() as u32;
    let mut code = false;
    syntax.scan(&format!("{}({}", &text[..at], &text[at..]), |at, _| {
        code |= at == place;
    });
    Some(code)
}

#[derive(Default)]
struct Cache {
    used: bool,
    source: Option<(Weak<LayoutJob>, Syntax, Id)>,
    work: Option<(Id, Arc<OnceLock<Index>>)>,
    jump: Option<(Id, Id, CCursorRange)>,
    composing: Option<Id>,
}

impl egui::cache::CacheTrait for Cache {
    fn update(&mut self) {
        if !std::mem::take(&mut self.used) {
            self.source = None;
            self.jump = None;
            self.composing = None;
            // Keep track of a worker until it exits so briefly leaving the
            // editor cannot launch duplicate scans of a large file.
            if self
                .work
                .as_ref()
                .is_some_and(|(_, work)| work.get().is_some())
            {
                self.work = None;
            }
        }
    }

    fn len(&self) -> usize {
        usize::from(self.work.is_some() || self.composing.is_some())
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

impl Cache {
    fn key(&mut self, job: &Arc<LayoutJob>, syntax: Syntax) -> Id {
        if let Some((original, language, key)) = &self.source
            && *language == syntax
            && original.as_ptr() == Arc::as_ptr(job)
        {
            return *key;
        }
        // A width or font change can produce a new layout of the same text.
        let key = Id::new((syntax, job.text.as_str()));
        self.source = Some((Arc::downgrade(job), syntax, key));
        key
    }

    fn lookup(
        &mut self,
        ctx: &Context,
        job: &Arc<LayoutJob>,
        syntax: Syntax,
        key: Id,
    ) -> Option<&Index> {
        if self
            .work
            .as_ref()
            .is_none_or(|(old, index)| *old != key && index.get().is_some())
        {
            let index = Arc::new(OnceLock::new());
            if job.text.len() <= super::HIGHLIGHT_LIMIT {
                let _ = index.set(Index::build(&job.text, syntax));
            } else {
                let (source, ready, repaint) = (job.clone(), index.clone(), ctx.clone());
                let started = std::thread::Builder::new()
                    .name("editor-brackets".into())
                    .spawn(move || {
                        let _ = ready.set(Index::build(&source.text, syntax));
                        repaint.request_repaint();
                    });
                if started.is_err() {
                    let _ = index.set(Index::default());
                }
            }
            self.work = Some((key, index));
        }
        // Coalesce rapid edits while the previous job finishes. Never use its
        // positions for the replacement text, even when lengths are equal.
        let (_, ready) = self.work.as_ref().filter(|(old, _)| *old == key)?;
        ready.get()
    }
}

#[derive(Default)]
struct CursorMatch {
    pair: Option<[usize; 2]>,
    target: Option<usize>,
}

/// The brackets to mark, and whether the cursor has to be shown for a jump.
pub(super) fn interact(
    ui: &Ui,
    output: &mut TextEditOutput,
    path: &Path,
) -> (Option<[usize; 2]>, bool) {
    let response = &output.response;
    if !response.has_focus()
        || ui.memory(|m| m.top_modal_layer().is_some())
        || egui::Popup::is_any_open(ui.ctx())
    {
        return (None, false);
    }
    let Some(range) = output.state.cursor.char_range() else {
        return (None, false);
    };
    let ime = ui.input(|input| {
        input.events.iter().rev().find_map(|event| match event {
            Event::Ime(egui::ImeEvent::Preedit(text)) => Some(!text.is_empty()),
            Event::Ime(_) => Some(false),
            _ => None,
        })
    });
    // Global commands have first refusal. Shift+backslash may be reported as
    // a pipe, and a localized keyboard can report only the physical position.
    let jump = ui.input_mut(|input| {
        let mut pressed = false;
        input.events.retain(|event| {
            if let Event::Key {
                key,
                physical_key,
                pressed: true,
                modifiers,
                ..
            } = event
                && modifiers.matches_exact(Modifiers::COMMAND | Modifiers::SHIFT)
                && (matches!(key, Key::Backslash | Key::Pipe)
                    || *physical_key == Some(Key::Backslash))
            {
                pressed = true;
                return false;
            }
            true
        });
        pressed
    });
    let owner = response.id;
    let syntax = Syntax::for_file(path);
    let ctx = ui.ctx();
    let result = ui.memory_mut(|m| {
        let cache = m.caches.cache::<Cache>();
        cache.used = true;
        if let Some(active) = ime {
            cache.composing = active.then_some(owner);
        } else if cache.composing != Some(owner) {
            cache.composing = None;
        }
        if ime.is_some() || cache.composing == Some(owner) {
            cache.jump = None;
            return CursorMatch::default();
        }
        if !jump && !range.is_empty() && cache.jump.is_none() {
            return CursorMatch::default();
        }
        let job = &output.galley.job;
        let key = cache.key(job, syntax);
        let request = (owner, key, range);
        let jump = jump || cache.jump == Some(request);
        cache.jump = jump.then_some(request);
        if !jump && !range.is_empty() {
            return CursorMatch::default();
        }
        let Some(index) = cache.lookup(ctx, job, syntax, key) else {
            return CursorMatch::default();
        };
        let at = range.as_sorted_char_range().start;
        let target = jump.then(|| index.jump(at).unwrap_or(at));
        let pair = index.pair(target.unwrap_or(at));
        cache.jump = None;
        CursorMatch { pair, target }
    });
    if let Some(target) = result.target {
        let at = CCursor {
            index: target,
            prefer_next_row: true,
        };
        output
            .state
            .cursor
            .set_char_range(Some(CCursorRange::one(at)));
        output.state.clone().store(ctx, owner);
        ctx.request_repaint();
    }
    (result.pair, result.target.is_some())
}

#[cfg(test)]
mod tests;
