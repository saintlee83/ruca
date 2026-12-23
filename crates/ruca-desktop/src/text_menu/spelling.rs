//! The word under the pointer and what the system's spell checker says of it. It is asked only
//! when a menu opens, so typing never waits for it.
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
