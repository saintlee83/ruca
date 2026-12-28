//! The colors of a text by its syntax. Finding them again takes far longer than a frame may
//! last, so a worker does it, and until it is done they move with the text around an edit.
use super::{common_ends, egui};
use crate::{job::Job, markdown::notes};
use egui::{
    Context, Style, Ui,
    text::{LayoutJob, TextFormat},
};
use egui_extras::syntax_highlighting::{CodeTheme, highlight};
use std::{
    ops::Range,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::Duration,
};

/// Bytes where another format begins, and the formats they name. Before the first one the
/// text has its own color.
#[derive(Clone, Default)]
pub(super) struct Tokens {
    pub starts: Vec<(usize, usize)>,
    pub formats: Arc<Vec<TextFormat>>,
}

/// A text a worker reads.
#[derive(Clone)]
struct Work {
    text: Arc<LayoutJob>,
    job: Arc<Mutex<Job<Tokens>>>,
}

#[derive(Clone, Default)]
pub(crate) struct Colors {
    tokens: Arc<Tokens>,
    /// The text the tokens lie in, and whether they were read from just this one.
    text: Option<Arc<LayoutJob>>,
    fresh: bool,
    language: String,
    theme: Option<CodeTheme>,
    work: Option<Work>,
}

#[cfg(test)]
thread_local! {
    /// How many texts were given to a worker.
    pub(crate) static STARTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Colors {
    /// Brings the colors to the text about to be painted.
    pub fn update(&mut self, ui: &Ui, text: &Arc<LayoutJob>, language: Option<&str>) {
        let Some(language) = language else {
            *self = Self::default();
            return;
        };
        // Not `from_style`: that is another one in each font, and the colors would be read again.
        let theme = if ui.visuals().dark_mode {
            CodeTheme::dark(12.)
        } else {
            CodeTheme::light(12.)
        };
        if self.language != language || self.theme.as_ref() != Some(&theme) {
            *self = Self {
                language: language.to_owned(),
                theme: Some(theme.clone()),
                ..Self::default()
            };
        }
        self.settle(Duration::ZERO);
        self.follow(text);
        if self.fresh || self.work.is_some() {
            return;
        }
        let (code, style, language) = (text.clone(), ui.style().clone(), language.to_owned());
        #[cfg(test)]
        STARTED.set(STARTED.get() + 1);
        let job = Job::start(ui.ctx(), move || {
            Ok(tokens(&style, &theme, &code.text, &language))
        });
        self.work = Some(Work {
            text: text.clone(),
            job: Arc::new(Mutex::new(job)),
        });
        // Most files are read by then. The others are shown plain at first.
        if self.tokens.starts.is_empty() {
            self.settle(Duration::from_millis(30));
            self.follow(text);
        }
    }

    /// Takes over what the worker has read, if it is done before `limit`.
    fn settle(&mut self, limit: Duration) {
        let Some(Work { text, job }) = &self.work else {
            return;
        };
        let found = job
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .settle(limit);
        let Some(found) = found else {
            return;
        };
        // A worker that failed would fail again: the text keeps the colors it has.
        if let Ok(tokens) = found {
            self.tokens = Arc::new(tokens);
            self.text = Some(text.clone());
        }
        self.fresh = true;
        self.work = None;
    }

    /// Whether these are the colors of `text` in this language.
    pub fn of(&self, text: &str, language: &str) -> bool {
        self.language == language && self.text.as_ref().is_some_and(|own| own.text == text)
    }

    pub fn language(&self) -> &str {
        &self.language
    }

    /// Whether a worker reads the text.
    pub fn reads(&self) -> bool {
        self.work.is_some()
    }

    /// Moves the tokens of the text before an edit to their places in `text`.
    pub fn follow(&mut self, text: &Arc<LayoutJob>) {
        let Some(before) = self.text.replace(text.clone()) else {
            return;
        };
        if Arc::ptr_eq(&before, text) || before.text == text.text {
            return;
        }
        self.fresh = false;
        let (head, tail) = common_ends(&before.text, &text.text);
        let (cut, end) = (before.text.len() - tail, text.text.len() - tail);
        let tokens = &mut Arc::make_mut(&mut self.tokens).starts;
        let first = tokens.partition_point(|(at, _)| *at < head);
        let next = tokens.partition_point(|(at, _)| *at < cut);
        for (at, _) in &mut tokens[next..] {
            *at = *at - cut + end;
        }
        // The last token the edit took the beginning of goes on behind it.
        if first < next {
            let (_, format) = tokens[next - 1];
            tokens.splice(first..next, [(end, format)]);
        }
    }

    pub fn is_fresh(&self) -> bool {
        self.fresh
    }

    /// The formats from the byte `from` on, each with the byte it ends at.
    pub fn at(&self, from: usize) -> impl Iterator<Item = (usize, Option<&TextFormat>)> {
        let Tokens { starts, formats } = &*self.tokens;
        let next = starts.partition_point(|(start, _)| *start <= from);
        (next..=starts.len()).map(move |next| {
            let end = starts.get(next).map_or(usize::MAX, |(at, _)| *at);
            let format = next.checked_sub(1).map(|at| &formats[starts[at].1]);
            (end, format)
        })
    }
}

fn tokens(style: &Style, theme: &CodeTheme, code: &str, language: &str) -> Tokens {
    // egui_extras keeps its syntaxes in a context, which it locks while it reads a text. The
    // window's own would stop with it.
    static CONTEXT: LazyLock<Mutex<Context>> = LazyLock::new(Mutex::default);
    let ctx = CONTEXT.lock().unwrap_or_else(PoisonError::into_inner);
    let job = highlight(&ctx, style, theme, code, language);
    // It keeps its last results, too, until two frames have ended.
    for _ in 0..2 {
        ctx.memory_mut(|m| m.caches.update());
    }
    let mut formats: Vec<TextFormat> = vec![];
    let mut starts: Vec<(usize, usize)> = vec![];
    // The syntax of Markdown does not know the links to notes.
    let links = if matches!(language, "md" | "markdown" | "mdx") {
        notes::places(code)
    } else {
        vec![]
    };
    let mut links = links.into_iter().peekable();
    let ink = style.visuals.hyperlink_color;
    for section in job.sections {
        let Range { start: mut at, end } = section.byte_range;
        while at < end {
            while links.next_if(|link| link.end <= at).is_some() {}
            let mut own = section.format.clone();
            let to = match links.peek() {
                Some(link) if link.start <= at => {
                    (own.color, own.underline) = (ink, (1., ink.gamma_multiply(0.45)).into());
                    link.end
                }
                Some(link) => link.start,
                None => end,
            };
            let known = formats.iter().position(|format| *format == own);
            let format = known.unwrap_or_else(|| {
                formats.push(own);
                formats.len() - 1
            });
            if starts.last().is_none_or(|(_, last)| *last != format) {
                starts.push((at, format));
            }
            at = to.min(end);
        }
    }
    Tokens {
        starts,
        formats: Arc::new(formats),
    }
}
