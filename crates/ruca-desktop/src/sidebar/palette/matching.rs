//! How the palette compares what was typed with a row's names, and which row comes first, as
//! Orca's `src/shared/palette-match` does: every word typed has to be in one of the names, in
//! any order.
use crate::search::fold;

/// Orca's limits. Nothing matches longer text.
const MAX_BYTES: usize = 2 * 1024;
const MAX_WORDS: usize = 16;
/// The most names a row has.
const MAX_FIELDS: usize = 5;

const HOUR: u64 = 60 * 60 * 1000;
const DAY: u64 = 24 * HOUR;
const WEEK: u64 = 7 * DAY;

/// The text of the field, folded once for all rows.
#[derive(Default)]
pub(in crate::sidebar) struct Query {
    pub whole: String,
    words: Vec<Word>,
}

struct Word {
    text: String,
    /// Letters only or digits only: it cannot span two words of a name.
    single: bool,
    /// One Latin letter or digit, which is inside nearly every name: it only starts a word.
    letter: bool,
}

impl Query {
    pub fn of(typed: &str) -> Option<Self> {
        if typed.len() > MAX_BYTES {
            return None;
        }
        let folded = fold(typed);
        let mut words: Vec<Word> = vec![];
        for text in folded.split_whitespace() {
            if words.iter().any(|word| word.text == text) {
                continue;
            }
            words.push(Word {
                text: text.to_owned(),
                single: text.chars().all(char::is_alphabetic) || text.chars().all(char::is_numeric),
                letter: text.len() == 1 && text.as_bytes()[0].is_ascii_alphanumeric(),
            });
        }
        let whole = folded.split_whitespace().collect::<Vec<_>>().join(" ");
        (words.len() <= MAX_WORDS).then_some(Self { whole, words })
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    /// Whether any of the words is in this name.
    pub fn touches(&self, name: &Field) -> bool {
        self.words.iter().any(|word| name.strength(word).is_some())
    }
}

/// A name, folded as the query is, and where its words start.
#[derive(Default)]
pub(in crate::sidebar) struct Field {
    text: String,
    starts: Vec<usize>,
}

impl Field {
    pub fn of(name: &str) -> Self {
        let text = fold(name);
        // `fooBar` has two words. Only a plain name keeps its places when it is folded.
        let humps = if name.is_ascii() {
            name.as_bytes()
        } else {
            &[]
        };
        let upper = |at: usize| humps.get(at).is_some_and(u8::is_ascii_uppercase);
        let mut starts = vec![];
        let mut before = ' ';
        for (at, c) in text.char_indices() {
            let turns = !before.is_alphanumeric()
                || before.is_alphabetic() != c.is_alphabetic()
                || upper(at) && !upper(at - 1);
            if before.is_whitespace() && !c.is_whitespace() || c.is_alphanumeric() && turns {
                starts.push(at);
            }
            before = c;
        }
        Self { text, starts }
    }

    /// How well a word typed is found here, best first.
    fn strength(&self, word: &Word) -> Option<u8> {
        let mut best = None;
        for &at in &self.starts {
            if !self.text[at..].starts_with(&word.text) {
                continue;
            }
            let after = at + word.text.len();
            let next = self.text[after..].chars().next();
            let chunk = self.text[..at].ends_with(char::is_whitespace) || at == 0;
            let ends = if word.single {
                next.is_none_or(|c| !c.is_alphanumeric()) || self.starts.contains(&after)
            } else {
                chunk && next.is_none_or(char::is_whitespace)
            };
            let strength = match ends {
                true => WHOLE,
                false if word.single || chunk => START,
                false => SPAN,
            };
            best = Some(best.map_or(strength, |best: u8| best.min(strength)));
            if best == Some(WHOLE) {
                return best;
            }
        }
        best.or_else(|| (!word.letter && self.text.contains(&word.text)).then_some(INSIDE))
    }

    /// Where the whole text stands in this name: first, at a later word, or not as one phrase.
    fn phrase(&self, whole: &str) -> u8 {
        if self.text.starts_with(whole) {
            return 0;
        }
        let later = |at: &usize| self.text[*at..].starts_with(whole);
        if self.starts.iter().any(later) { 1 } else { 2 }
    }
}

const WHOLE: u8 = 0;
const START: u8 = 1;
/// At the start of a word, but over more than one.
const SPAN: u8 = 2;
const INSIDE: u8 = 3;
const NOWHERE: u8 = u8::MAX;

/// What a name is to its row.
#[derive(Clone, Copy, PartialEq)]
pub(in crate::sidebar) enum Place {
    /// The title.
    Name,
    /// Another name of the same thing, such as a branch.
    Beside,
    /// What else tells of it, such as its project, but does not name it.
    About,
    /// The workspace a tab is in, its branch and its project.
    Holder,
}

impl Place {
    fn far(self) -> u8 {
        match self {
            Self::Name => 0,
            Self::Beside | Self::About => 1,
            Self::Holder => 2,
        }
    }
}

/// Where a word is found and how well.
fn places<'a>(
    word: &'a [u8; MAX_FIELDS],
    names: &'a [(&Field, Place)],
) -> impl Iterator<Item = (u8, Place)> + 'a {
    let cells = word.iter().zip(names);
    cells
        .filter(|(strength, _)| **strength != NOWHERE)
        .map(|(strength, (_, place))| (*strength, *place))
}

/// How good a match is across sections, Orca's quality classes. Lower is better.
const EXACT_INTENT: u8 = 0;
pub(super) const EXACT: u8 = 1;
const PREFIX: u8 = 2;
const EXACT_HOLDER: u8 = 3;
const PARTIAL: u8 = 4;
pub(super) const NONE: u8 = 5;

/// How well a row matches. The order of the fields is Orca's order of rows, best first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::sidebar) struct Hit {
    /// The text is not the whole of one of the row's own names.
    pub partly: bool,
    /// A word typed is only somewhere inside a word.
    pub inside: bool,
    far: u8,
    held: u8,
    strength: u8,
    phrase: u8,
    pub class: u8,
}

impl Hit {
    /// Behind every row that has the words in its names.
    pub const LAST: Self = Self {
        partly: true,
        inside: true,
        far: NOWHERE,
        held: 0,
        strength: NOWHERE,
        phrase: 2,
        class: PARTIAL,
    };

    /// `None` if a word is in none of the names.
    pub fn of(query: &Query, names: &[(&Field, Place)]) -> Option<Self> {
        debug_assert!(names.len() <= MAX_FIELDS);
        let mut found = [[NOWHERE; MAX_FIELDS]; MAX_WORDS];
        for (word, cells) in query.words.iter().zip(&mut found) {
            let mut any = false;
            for ((field, _), cell) in names.iter().zip(cells) {
                *cell = field.strength(word).unwrap_or(NOWHERE);
                any |= *cell != NOWHERE;
            }
            if !any {
                return None;
            }
        }
        // For each thing that counts, the word that does worst at its best name for it.
        let found = &found[..query.words.len()];
        let worst = found.iter().map(|word| {
            let inside = places(word, names).map(|(strength, _)| strength == INSIDE);
            inside.min().unwrap_or(false)
        });
        let inside = worst.max().unwrap_or(false);
        let fits = |strength: u8| inside || strength != INSIDE;
        let worst = found.iter().map(|word| {
            let near = places(word, names).filter(|(strength, _)| fits(*strength));
            near.map(|(_, place)| place.far()).min().unwrap_or(0)
        });
        let far = worst.max().unwrap_or(0);
        let (mut held, mut strength) = (0, WHOLE);
        for word in found {
            let near = places(word, names).filter(|(s, place)| fits(*s) && place.far() <= far);
            let best = near.map(|(s, place)| (place == Place::Holder, s)).min();
            if let Some((holder, s)) = best {
                held += holder as u8;
                strength = strength.max(s);
            }
        }

        let named = |(field, place): &(&Field, Place)| {
            matches!(place, Place::Name | Place::Beside) && field.text == query.whole
        };
        let partly = query.is_empty() || !names.iter().any(named);
        let phrase = names.iter().filter(|(_, place)| place.far() <= far);
        let phrase = phrase.map(|(field, _)| field.phrase(&query.whole)).min();
        let class = match strength {
            WHOLE if partly && held as usize == found.len() => EXACT_HOLDER,
            WHOLE => EXACT,
            START | SPAN if held as usize != found.len() => PREFIX,
            _ => PARTIAL,
        };
        Some(Self {
            partly,
            inside,
            far,
            held,
            strength,
            phrase: phrase.unwrap_or(2),
            class,
        })
    }

    /// For a command or a setting: Orca puts these before workspaces only when the text is
    /// their name, and never for a word somewhere in it.
    pub fn intent(self) -> Self {
        let class = match (self.partly, self.phrase) {
            (false, _) => EXACT_INTENT,
            (true, 0) => PREFIX,
            _ => PARTIAL,
        };
        Self { class, ..self }
    }

    /// Workspaces that match alike are in the order of when they were used: first the ones of
    /// the last hour, day and week, and among those the text as one phrase counts more.
    pub fn with_age(self, used: Option<u64>, now: u64) -> impl Ord {
        let used = used.map(|at| at.min(now)).filter(|at| *at > 0);
        let age = used.map_or(u64::MAX, |at| match now - at {
            ago if ago < HOUR => 0,
            ago if ago < DAY => 1,
            ago => 2 + ago / WEEK,
        });
        let alike = Self { phrase: 0, ..self };
        (alike, age, self.phrase, std::cmp::Reverse(used))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(typed: &str, name: &str, others: &[(&str, Place)]) -> Option<Hit> {
        let mut fields = vec![(Field::of(name), Place::Name)];
        fields.extend(others.iter().map(|(text, place)| (Field::of(text), *place)));
        let names: Vec<_> = fields.iter().map(|(field, at)| (field, *at)).collect();
        Hit::of(&Query::of(typed)?, &names)
    }

    /// The names in the order they are listed for `typed`.
    fn order<'a>(typed: &str, names: &[&'a str]) -> Vec<&'a str> {
        let mut found: Vec<_> = names
            .iter()
            .filter_map(|name| Some((hit(typed, name, &[])?, *name)))
            .collect();
        found.sort_by_key(|(hit, _)| *hit);
        found.into_iter().map(|(_, name)| name).collect()
    }

    #[test]
    fn every_word_has_to_be_in_one_of_the_names_in_any_order() {
        let others = [
            ("feature/checkout-fix", Place::Beside),
            ("shop", Place::About),
        ];
        for typed in [
            "shop pay",
            "pay shop",
            "fix pay shop",
            "CHECKOUT  Payment",
            "shop shop",
            "feature/ pay",
            "",
        ] {
            assert!(hit(typed, "Payment page", &others).is_some(), "{typed}");
        }
        for typed in ["shop pay zebra", "payshop", "x"] {
            assert!(hit(typed, "Payment page", &others).is_none(), "{typed}");
        }
        // One letter starts a word: it is inside nearly every name.
        assert!(hit("p", "Payment page", &[]).is_some() && hit("m", "Payment", &[]).is_none());
        // What nobody types matches nothing.
        assert!(Query::of(&"a".repeat(3000)).is_none());
        let words: String = (0..40).map(|n| format!("w{n} ")).collect();
        assert!(Query::of(&words).is_none());
    }

    #[test]
    fn names_are_ordered_as_orca_orders_them() {
        let names = [
            "unlogin",
            "fix login",
            "login page",
            "loginPage2",
            "logins",
            "login",
        ];
        assert_eq!(
            order("login", &names),
            [
                "login",
                "login page",
                "loginPage2",
                "fix login",
                "logins",
                "unlogin"
            ]
        );
        // The start of a word inside a name, by its hump, its digit or a separator.
        for (typed, name) in [("page", "loginPage"), ("2", "v2"), ("fix", "a/b-fix")] {
            assert_eq!(
                hit(typed, name, &[]).unwrap().class,
                EXACT,
                "{typed} {name}"
            );
        }
        assert_eq!(hit("pag", "loginPage", &[]).unwrap().class, PREFIX);
        assert_eq!(hit("agi", "paging", &[]).unwrap().class, PARTIAL);
        // The name counts more than the branch, that more than the project, and a name that is
        // the whole text more than all.
        let branch = hit("api", "Login", &[("api", Place::Beside)]).unwrap();
        let name = hit("api", "api login", &[]).unwrap();
        let project = hit("api", "Login", &[("api", Place::About)]).unwrap();
        let holder = hit("api", "Login", &[("api", Place::Holder)]).unwrap();
        assert!(branch < name && name < project && project < holder);
        assert_eq!((project.class, holder.class), (EXACT, EXACT_HOLDER));
        // Found in the tab's own name and in its project, a word counts for the name.
        let both = hit("api", "Apis", &[("api", Place::Holder)]).unwrap();
        assert_eq!((both.held, both.class), (0, PREFIX));
    }

    #[test]
    fn a_name_is_found_however_its_letters_are_stored() {
        use unicode_normalization::UnicodeNormalization;
        for (typed, name) in [
            ("한글", "한글 정리"),
            ("résu", "Résumé"),
            ("정리 한글", "한글-정리"),
        ] {
            let stored: String = name.nfd().collect();
            assert_ne!(stored, name);
            assert!(hit(typed, &stored, &[]).is_some(), "{typed}");
            let typed: String = typed.nfd().collect();
            assert!(hit(&typed, name, &[]).is_some(), "{typed}");
        }
        // One Korean syllable says as much as a word.
        assert!(hit("글", "한글", &[]).is_some());
    }

    #[test]
    fn of_two_alike_the_one_used_lately_comes_first() {
        let now = 100 * WEEK;
        let alike = hit("log", "login", &[]).unwrap();
        let ages = [
            Some(now),
            Some(now - 2 * HOUR),
            Some(now - 3 * DAY),
            Some(DAY),
            None,
        ];
        let keys: Vec<_> = ages.iter().map(|at| alike.with_age(*at, now)).collect();
        assert!(keys.is_sorted());
        // A clock that was set back does not make an unused one new.
        assert!(alike.with_age(Some(now + DAY), now) == alike.with_age(Some(now), now));
        // Better names go before newer ones.
        let better = hit("login", "login", &[]).unwrap();
        let worse = hit("login", "logins", &[]).unwrap();
        assert!(better.with_age(None, now) < worse.with_age(Some(now), now));
    }
}
