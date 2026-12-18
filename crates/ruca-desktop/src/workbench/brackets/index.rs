//! Character offsets match egui's CCursor, including across a wrapped row.
//! Build once in source order. A caret lookup needs one binary search.
use super::lex::Syntax;

const NONE: u32 = u32::MAX;

struct Token {
    at: u32,
    mate: u32,
    outer: u32,
}

#[derive(Default)]
pub(super) struct Index(Vec<Token>);

impl Index {
    pub fn build(text: &str, syntax: Syntax) -> Self {
        // Files are capped well below this. An enormous unsaved paste must
        // never overflow the compact positions used by the index.
        if text.len() >= NONE as usize {
            return Self::default();
        }
        let mut tokens = Vec::<Token>::new();
        let mut top = NONE;
        let mut stack = Vec::new();
        let mut counts = [0usize; 3];
        syntax.scan(text, |at, c| {
            let kind = match c {
                b'(' | b')' => 0,
                b'[' | b']' => 1,
                _ => 2,
            };
            let mut token = Token {
                at,
                mate: NONE,
                outer: top,
            };
            if matches!(c, b'(' | b'[' | b'{') {
                top = tokens.len() as u32;
                stack.push(kind as u8);
                counts[kind] += 1;
            } else if counts[kind] > 0 {
                // Recover an outer pair across an unfinished inner one, but
                // never connect two crossing pairs. Each opener is popped once.
                while let Some(last) = stack.pop() {
                    let open = &mut tokens[top as usize];
                    top = open.outer;
                    counts[last as usize] -= 1;
                    if last as usize == kind {
                        open.mate = at;
                        token.mate = open.at;
                        token.outer = top;
                        break;
                    }
                }
            }
            tokens.push(token);
        });
        // Skip unmatched ancestors once, not on every subsequent cursor move.
        for i in 0..tokens.len() {
            if let Some(parent) = tokens.get(tokens[i].outer as usize)
                && parent.mate == NONE
            {
                tokens[i].outer = parent.outer;
            }
        }
        Self(tokens)
    }

    fn near(&self, caret: usize) -> (Option<[usize; 2]>, Option<usize>) {
        let next = self.0.partition_point(|t| (t.at as usize) < caret);
        let right = self.0.get(next);
        let left = next.checked_sub(1).map(|i| &self.0[i]);
        // Monaco chooses the bracket starting at the caret when both sides
        // touch different pairs. Otherwise show the innermost enclosing pair.
        let token = right
            .filter(|t| t.at as usize == caret && t.mate != NONE)
            .or_else(|| left.filter(|t| t.at as usize + 1 == caret && t.mate != NONE))
            .or_else(|| {
                let previous = left?;
                if previous.mate != NONE && previous.at < previous.mate {
                    Some(previous)
                } else {
                    self.0.get(previous.outer as usize)
                }
            });
        let pair = token.map(|t| [t.at.min(t.mate) as usize, t.at.max(t.mate) as usize]);
        (pair, right.map(|t| t.at as usize))
    }

    pub fn pair(&self, caret: usize) -> Option<[usize; 2]> {
        self.near(caret).0
    }

    pub fn jump(&self, caret: usize) -> Option<usize> {
        let (pair, next) = self.near(caret);
        match pair {
            Some([open, close]) => Some(if caret >= close { open } else { close }),
            None => next,
        }
    }
}
