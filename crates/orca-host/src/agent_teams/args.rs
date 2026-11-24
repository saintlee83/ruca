use std::collections::{BTreeMap, BTreeSet};

pub(super) type Error = &'static str;
pub(super) const BAD: Error = "invalid or unsupported arguments";
#[derive(Default)]
pub(super) struct Args<'a> {
    pub flags: BTreeSet<char>,
    pub value: BTreeMap<char, &'a str>,
    pub words: Vec<&'a str>,
}
impl<'a> Args<'a> {
    pub fn parse(args: &[&'a str], bools: &str, values: &str) -> Result<Self, Error> {
        let mut out = Self::default();
        let mut iter = args.iter().copied();
        while let Some(s) = iter.next() {
            if s == "--" {
                out.words.extend(iter);
                break;
            }
            if !s.starts_with('-') || s == "-" {
                out.words.push(s);
                continue;
            }
            let mut chars = s[1..].chars();
            while let Some(c) = chars.next() {
                if bools.contains(c) {
                    out.flags.insert(c);
                } else if values.contains(c) {
                    let v = if chars.as_str().is_empty() {
                        iter.next().ok_or(BAD)?
                    } else {
                        chars.as_str()
                    };
                    if out.value.insert(c, v).is_some() {
                        return Err(BAD);
                    }
                    break;
                } else {
                    return Err(BAD);
                }
            }
        }
        Ok(out)
    }
    pub fn target(&self, default: u32, allow_window: bool) -> Result<u32, Error> {
        match self.value.get(&'t').copied() {
            None => Ok(default),
            Some("ruca" | "orca" | "ruca:0" | "orca:0" | "@0" | "$0") if allow_window => {
                Ok(default)
            }
            Some(v) => v
                .strip_prefix('%')
                .and_then(|n| n.parse::<u32>().ok())
                .ok_or("unknown pane"),
        }
    }
    pub fn flag(&self, c: char) -> bool {
        self.flags.contains(&c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn target_and_flags_cannot_select_an_external_server_or_window() {
        let a = Args::parse(&["-dhP", "-t%2", "--", "cat"], "dhP", "t").unwrap();
        assert!(a.flag('P'));
        assert_eq!(a.target(1, false), Ok(2));
        assert_eq!(a.words, ["cat"]);
        assert!(Args::parse(&["-t%2", "-t%3"], "", "t").is_err());
        assert!(Args::parse(&["-S", "/another/socket"], "", "t").is_err());
        for target in ["other:0", "other", "@81", "123"] {
            assert!(
                Args::parse(&["-t", target], "", "t")
                    .unwrap()
                    .target(1, true)
                    .is_err()
            );
        }
    }
}
