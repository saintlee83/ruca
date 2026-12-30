//! The word under the pointer and what the system's spell checker says of it. It is asked only
//! when a menu opens, or for the optional bounded check in the chat composer.
use eframe::egui::Context;
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// A misspelled word: its characters in the field's text, and the system's guesses.
#[derive(Clone)]
pub(super) struct Word {
    pub range: Range<usize>,
    pub text: String,
    pub guesses: Vec<String>,
}

/// The misspelled word that touches the `at`th character of `text`.
pub(super) fn word(text: &str, at: usize) -> Option<Word> {
    let byte = super::byte(text, at);
    let line = text[..byte].rfind('\n').map_or(0, |i| i + 1);
    let end = text[byte..].find('\n').map_or(text.len(), |i| byte + i);
    let (start, found) = text[line..end]
        .unicode_word_indices()
        .map(|(i, word)| (line + i, word))
        .take_while(|(start, _)| *start <= byte)
        .last()
        .filter(|(start, word)| byte <= start + word.len())?;
    let guesses = system::guesses(found)?;
    let first = text[..start].chars().count();
    Some(Word {
        range: first..first + found.chars().count(),
        text: found.to_owned(),
        guesses,
    })
}

pub(super) use system::learn;

#[cfg(all(target_os = "linux", not(test)))]
mod linux;
#[cfg(all(windows, not(test)))]
mod windows;
#[cfg(any(windows, target_os = "linux", test))]
mod worker;

// Only normalized language codes become dictionary basenames. GLib includes
// regional fallbacks and a final C even for a non-English primary locale.
#[cfg(any(test, target_os = "linux"))]
fn locales<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut choices = vec![];
    let mut standard = false;
    for name in names.take(32) {
        let Some(name) = name.split(['.', '@']).next() else {
            continue;
        };
        if matches!(name, "C" | "POSIX") {
            standard = true;
            continue;
        }
        let mut parts = name.split(['_', '-']);
        let language = parts.next().unwrap_or_default();
        if !(2..=3).contains(&language.len()) || !language.bytes().all(|b| b.is_ascii_alphabetic())
        {
            continue;
        }
        let mut tag = language.to_ascii_lowercase();
        if let Some(region) = parts.next() {
            if parts.next().is_some()
                || region.len() != 2
                || !region.bytes().all(|b| b.is_ascii_alphabetic())
            {
                continue;
            }
            tag.push('_');
            tag.push_str(&region.to_ascii_uppercase());
        }
        if !choices.contains(&tag) {
            choices.push(tag);
        }
    }
    if standard && choices.is_empty() {
        choices.extend(["en_US".into(), "en".into()]);
    }
    choices
}

#[cfg(all(not(test), any(windows, target_os = "linux")))]
fn with_worker<T>(ctx: &Context, apply: impl FnOnce(&mut worker::Worker) -> T) -> T {
    use std::sync::{Arc, Mutex};
    #[cfg(target_os = "linux")]
    let open = linux::open;
    #[cfg(windows)]
    let open = windows::open;
    let shared = ctx.data_mut(|d| {
        d.get_temp_mut_or_insert_with(eframe::egui::Id::new("chat-local-spelling"), || {
            Arc::new(Mutex::new(worker::Worker::start(open)))
        })
        .clone()
    });
    let mut worker = shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let value = apply(&mut worker);
    let pending = worker.pending();
    drop(worker);
    // Poll only while waiting and only on the viewport displaying this
    // draft or the settings panel. The worker retains no window or context.
    if pending {
        ctx.request_repaint_after(std::time::Duration::from_millis(75));
    }
    value
}

pub(crate) fn availability(ctx: &Context) -> (bool, String) {
    #[cfg(test)]
    {
        let _ = ctx;
        (true, "Use the local dictionary in the message box.".into())
    }
    #[cfg(all(not(test), target_os = "macos"))]
    {
        let _ = ctx;
        if objc2::MainThreadMarker::new().is_some()
            && !objc2_app_kit::NSSpellChecker::sharedSpellChecker()
                .availableLanguages()
                .is_empty()
        {
            (
                true,
                "Use the system dictionary. Right-click a marked word to choose a correction."
                    .into(),
            )
        } else {
            (false, "No macOS spelling dictionary is available.".into())
        }
    }
    #[cfg(all(not(test), any(windows, target_os = "linux")))]
    {
        with_worker(ctx, worker::Worker::status)
    }
    #[cfg(not(any(test, windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = ctx;
        (
            false,
            "Local spell checking is unavailable on this system.".into(),
        )
    }
}

#[cfg(all(not(test), not(target_os = "macos")))]
pub(crate) fn check(ctx: &Context, words: &[&str]) -> Vec<bool> {
    #[cfg(any(windows, target_os = "linux"))]
    {
        with_worker(ctx, |worker| worker.check(words))
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = ctx;
        vec![false; words.len()]
    }
}

/// Chat checks a bounded number of distinct words in the visible draft.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn misspelled(word: &str) -> bool {
    #[cfg(all(target_os = "macos", not(test)))]
    {
        if objc2::MainThreadMarker::new().is_none() {
            return false;
        }
        let checker = objc2_app_kit::NSSpellChecker::sharedSpellChecker();
        let text = objc2_foundation::NSString::from_str(word);
        let wrong = checker.checkSpellingOfString_startingAt(&text, 0);
        wrong.location == 0 && wrong.length == text.length()
    }
    #[cfg(test)]
    {
        system::guesses(word).is_some()
    }
}

#[cfg(all(target_os = "macos", not(test)))]
mod system {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSSpellChecker;
    use objc2_foundation::NSString;

    /// Up to five guesses, as Orca offers, or `None` for a word that is spelled right.
    pub(in crate::text_menu) fn guesses(word: &str) -> Option<Vec<String>> {
        MainThreadMarker::new()?;
        let checker = NSSpellChecker::sharedSpellChecker();
        let word = NSString::from_str(word);
        let wrong = checker.checkSpellingOfString_startingAt(&word, 0);
        // A part of the word, as in an identifier, is not the word to replace or learn.
        if wrong.location != 0 || wrong.length != word.length() {
            return None;
        }
        let guesses = checker
            .guessesForWordRange_inString_language_inSpellDocumentWithTag(wrong, &word, None, 0);
        Some(
            guesses
                .into_iter()
                .flat_map(|list| list.to_vec())
                .take(5)
                .map(|guess| guess.to_string())
                .collect(),
        )
    }

    /// Adds `word` to the user's own dictionary.
    pub(in crate::text_menu) fn learn(word: &str) {
        if MainThreadMarker::new().is_some() {
            NSSpellChecker::sharedSpellChecker().learnWord(&NSString::from_str(word));
        }
    }
}

#[cfg(all(not(target_os = "macos"), not(test)))]
mod system {
    pub(in crate::text_menu) fn guesses(_: &str) -> Option<Vec<String>> {
        None
    }
    pub(in crate::text_menu) fn learn(_: &str) {}
}

#[cfg(test)]
pub(crate) fn checked_words() -> Vec<String> {
    system::ASKED.take()
}

/// Tests must never reach the user's dictionary.
#[cfg(test)]
pub(super) mod system {
    use std::cell::RefCell;

    thread_local! {
        pub(in crate::text_menu) static ASKED: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
        pub(in crate::text_menu) static LEARNED: RefCell<Vec<String>> = const { RefCell::new(vec![]) };
    }

    pub(in crate::text_menu) fn guesses(word: &str) -> Option<Vec<String>> {
        ASKED.with_borrow_mut(|asked| asked.push(word.to_owned()));
        (word == "wrld").then(|| vec!["world".into(), "wild".into()])
    }

    pub(in crate::text_menu) fn learn(word: &str) {
        LEARNED.with_borrow_mut(|learned| learned.push(word.to_owned()));
    }
}
