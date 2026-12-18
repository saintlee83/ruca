//! Kitty keyboard negotiation, shared by the live PTY and legacy session replay.
//! See [progressive enhancement](https://sw.kovidgoyal.net/kitty/keyboard-protocol/#progressive-enhancement).

#[derive(Clone, Default)]
pub struct KeyboardModes {
    stacks: [Vec<u8>; 2],
}

impl KeyboardModes {
    pub const DISAMBIGUATE: u8 = 1;
    pub const EVENT_TYPES: u8 = 2;
    pub const ALTERNATE_KEYS: u8 = 4;
    pub const ALL_KEYS: u8 = 8;
    pub const ASSOCIATED_TEXT: u8 = 16;
    const SUPPORTED: u8 = 31;
    const MAX_DEPTH: usize = 16;

    pub fn flags(&self, alternate: bool) -> u8 {
        self.stacks[usize::from(alternate)]
            .last()
            .copied()
            .unwrap_or(0)
    }

    /// Handle one CSI … u. Return the flags at this exact query position, so
    /// a following push or pop in the same read cannot change the reply.
    pub fn command(
        &mut self,
        alternate: bool,
        prefix: Option<u8>,
        params: &[&[u16]],
    ) -> Option<u8> {
        if params.iter().any(|p| p.len() != 1) {
            return None;
        }
        let first = params.first().map_or(0, |p| p[0]);
        let flags = (first & u16::from(Self::SUPPORTED)) as u8;
        let stack = &mut self.stacks[usize::from(alternate)];
        match prefix {
            Some(b'>') if params.len() <= 1 => {
                if stack.len() == Self::MAX_DEPTH {
                    stack.remove(0);
                }
                stack.push(flags);
            }
            Some(b'<') if params.len() <= 1 => {
                stack.truncate(stack.len().saturating_sub(usize::from(first.max(1))));
            }
            Some(b'=') if params.len() <= 2 => {
                let active = stack.last().copied().unwrap_or(0);
                let value = match params.get(1).map_or(1, |p| p[0]) {
                    1 => flags,
                    2 => active | flags,
                    3 => active & !flags,
                    _ => return None,
                };
                match stack.last_mut() {
                    Some(top) => *top = value,
                    None => stack.push(value),
                }
            }
            // An echoed reply can carry a literal zero. Only the bare
            // query needs a response.
            Some(b'?') if params.is_empty() => return Some(self.flags(alternate)),
            _ => {}
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn push_pop_modify_and_queries_are_independent_between_screens() {
        let mut modes = KeyboardModes::default();
        modes.command(false, Some(b'='), &[&[1]]);
        modes.command(false, Some(b'>'), &[&[8]]);
        modes.command(false, Some(b'='), &[&[7], &[2]]);
        assert_eq!(modes.command(false, Some(b'?'), &[]), Some(15));
        modes.command(false, Some(b'='), &[&[3], &[3]]);
        assert_eq!(modes.flags(false), 12);
        assert_eq!(modes.flags(true), 0);
        modes.command(true, Some(b'>'), &[&[u16::MAX]]);
        assert_eq!(modes.command(true, Some(b'?'), &[]), Some(31));
        assert_eq!(modes.command(true, Some(b'?'), &[&[0]]), None);
        modes.command(false, Some(b'>'), &[]);
        assert_eq!(modes.flags(false), 0);
        modes.command(false, Some(b'<'), &[&[2]]);
        assert_eq!(modes.flags(false), 1);
        modes.command(true, Some(b'<'), &[&[0]]);
        assert_eq!(modes.flags(true), 0);
        assert_eq!(modes.flags(false), 1);
    }

    #[test]
    fn excessive_pushes_are_bounded_and_invalid_modes_are_ignored() {
        let mut modes = KeyboardModes::default();
        for flags in 1..=17 {
            modes.command(false, Some(b'>'), &[&[flags]]);
        }
        modes.command(false, Some(b'='), &[&[1], &[99]]);
        modes.command(false, Some(b'>'), &[&[1, 2]]);
        assert_eq!(modes.flags(false), 17);
        modes.command(false, Some(b'<'), &[&[15]]);
        assert_eq!(modes.flags(false), 2);
        modes.command(false, Some(b'<'), &[&[u16::MAX]]);
        assert_eq!(modes.flags(false), 0);
    }
}
