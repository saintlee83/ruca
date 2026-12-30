//! The Windows Spell Checking API on one dedicated COM thread.
use super::worker::Dictionary;
use ::windows::{
    Win32::{
        Globalization::{
            CORRECTIVE_ACTION_NONE, GetUserDefaultLocaleName, GetUserPreferredUILanguages,
            ISpellChecker, ISpellCheckerFactory, MUI_LANGUAGE_NAME, SpellCheckerFactory,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
    },
    core::{PCWSTR, PWSTR},
};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Created only after successful initialization on this thread.
        unsafe { CoUninitialize() }
    }
}

pub(super) struct Checker {
    checker: ISpellChecker,
    language: String,
    // Release the spell checker before uninitializing the apartment.
    _apartment: Apartment,
}

fn languages() -> Vec<Vec<u16>> {
    let mut names = vec![0u16; 2048];
    let mut count = 0;
    let mut length = names.len() as u32;
    // SAFETY: length is in UTF-16 code units, including the final terminator.
    let found = unsafe {
        GetUserPreferredUILanguages(
            MUI_LANGUAGE_NAME,
            &mut count,
            Some(PWSTR(names.as_mut_ptr())),
            &mut length,
        )
    };
    let mut choices = vec![];
    if let Some(names) = names.get(..length as usize).filter(|_| found.is_ok()) {
        for tag in names
            .split(|&v| v == 0)
            .take_while(|tag| !tag.is_empty())
            .take(16)
        {
            let mut language = tag.to_vec();
            language.push(0);
            choices.push(language);
        }
    }
    let mut default = [0; 85];
    // SAFETY: The slice supplies its capacity and is writable for this call.
    let length = unsafe { GetUserDefaultLocaleName(&mut default) };
    if length > 1 {
        choices.push(default[..length as usize].to_vec());
    }
    choices
}

pub(super) fn open() -> Option<Checker> {
    // SAFETY: Native checker and factory are private to this worker. The
    // only input to the factory is a terminated system language tag.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let apartment = Apartment;
        let factory: ISpellCheckerFactory =
            CoCreateInstance(&SpellCheckerFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        for language in languages() {
            let tag = PCWSTR(language.as_ptr());
            if factory.IsSupported(tag).is_ok_and(|v| v.as_bool())
                && let Ok(checker) = factory.CreateSpellChecker(tag)
            {
                let language = String::from_utf16(&language[..language.len() - 1]).ok()?;
                return Some(Checker {
                    checker,
                    language,
                    _apartment: apartment,
                });
            }
        }
        None
    }
}

impl Dictionary for Checker {
    fn language(&self) -> &str {
        &self.language
    }
    fn wrong(&mut self, word: &str) -> Option<bool> {
        let mut text: Vec<_> = word.encode_utf16().collect();
        let length = text.len() as u32;
        text.push(0);
        // SAFETY: text remains live and terminated through enumeration.
        // S_FALSE leaves the optional spelling error empty.
        unsafe {
            let errors = self.checker.Check(PCWSTR(text.as_ptr())).ok()?;
            let mut issue = None;
            errors.Next(&mut issue).ok().ok()?;
            let Some(issue) = issue else {
                return Some(false);
            };
            Some(
                issue.StartIndex().ok()? == 0
                    && issue.Length().ok()? == length
                    && issue.CorrectiveAction().ok()? != CORRECTIVE_ACTION_NONE,
            )
        }
    }
}
