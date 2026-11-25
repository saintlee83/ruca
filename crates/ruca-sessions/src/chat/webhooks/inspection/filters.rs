use super::*;
use serde::{Deserialize, Serialize};

#[derive(Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Check {
    #[serde(default, rename = "where", skip_serializing_if = "Vec::is_empty")]
    clauses: Vec<Clause>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub text_contains: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    subject: Option<String>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    subject_from: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pick: Vec<String>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Clause {
    path: String,
    op: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    values: Vec<String>,
}
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}
enum Step<'a> {
    Key(&'a str),
    Index(usize),
}

fn path_steps(path: &str) -> Option<Vec<Step<'_>>> {
    if path.encode_utf16().count() > 200 {
        return None;
    }
    let mut steps = Vec::new();
    for part in path.split('.') {
        let end = part.find('[').unwrap_or(part.len());
        let (name, mut indices) = part.split_at(end);
        if name.is_empty()
            || name.contains(']')
            || name.chars().any(char::is_whitespace)
            || matches!(name, "__proto__" | "prototype" | "constructor")
        {
            return None;
        }
        steps.push(Step::Key(name));
        while !indices.is_empty() {
            let (number, rest) = indices.strip_prefix('[')?.split_once(']')?;
            if number.is_empty() || number.len() > 6 || !number.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            steps.push(Step::Index(number.parse().ok()?));
            indices = rest;
        }
    }
    matches!(steps.first(), Some(Step::Key("body" | "headers"))).then_some(steps)
}
fn field<'a>(body: &'a Value, headers: &'a Value, path: &str) -> Option<&'a Value> {
    let steps = path_steps(path)?;
    let mut value = match steps.first()? {
        Step::Key("body") => body,
        _ => headers,
    };
    for step in &steps[1..] {
        value = match step {
            Step::Key(key) => value.as_object()?.get(*key)?,
            Step::Index(i) => value.as_array()?.get(*i)?,
        };
    }
    Some(value)
}
fn scalar(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => n
            .as_f64()
            .filter(|n| n.fract() != 0. || n.abs() <= 9_007_199_254_740_991.)
            .map(|n| n.to_string()),
        _ => None,
    }
}
fn equals(v: &Value, expected: &str) -> bool {
    if v.is_number() {
        return scalar(v).is_some()
            && !expected.starts_with('+')
            && expected
                .parse::<f64>()
                .ok()
                .is_some_and(|n| n.is_finite() && v.as_f64() == Some(n));
    }
    scalar(v).as_deref() == Some(expected)
}
impl Check {
    pub fn from_cli(text: Option<String>, filters: Option<Value>) -> io::Result<Self> {
        let value = match (text, filters) {
            (None, Some(filters)) => {
                serde_json::from_value(filters).map_err(|_| invalid("Invalid webhook filters"))?
            }
            (text, None) => Self {
                text_contains: text,
                ..Self::default()
            },
            _ => return Err(invalid("Choose text or a JSON filter")),
        };
        value.validate()?;
        Ok(value)
    }
    pub fn validate(&self) -> io::Result<()> {
        let bounded = |s: &str| !s.is_empty() && s.encode_utf16().count() <= 200;
        let valid = self.clauses.len() <= 8
            && self.pick.len() <= 12
            && serde_json::to_vec(self)?.len() <= 2560
            && self
                .text_contains
                .iter()
                .chain(&self.subject)
                .all(|s| bounded(s))
            && self
                .pick
                .iter()
                .chain(&self.subject_from)
                .all(|s| path_steps(s).is_some())
            && self.clauses.iter().all(|c| {
                path_steps(&c.path).is_some()
                    && c.values.iter().all(|s| bounded(s))
                    && match c.op.as_str() {
                        "in" => (1..=10).contains(&c.values.len()),
                        "exists" | "!exists" => c.values.is_empty(),
                        "=" | "!=" | "contains" => c.values.len() == 1,
                        _ => false,
                    }
            });
        if valid {
            Ok(())
        } else {
            Err(invalid(
                "Invalid webhook filter path, operator, value or size",
            ))
        }
    }
    pub(super) fn matches(&self, body: &Value) -> bool {
        let headers = json!({});
        for c in &self.clauses {
            let value = field(body, &headers, &c.path).filter(|v| !v.is_null());
            let any = |predicate: &dyn Fn(&Value) -> bool| {
                value.is_some_and(|v| match v.as_array() {
                    Some(arr) => arr.iter().any(predicate),
                    None => predicate(v),
                })
            };
            let yes = match c.op.as_str() {
                "exists" => value.is_some(),
                "!exists" => value.is_none(),
                "contains" => any(&|v| {
                    scalar(v)
                        .is_some_and(|s| s.to_lowercase().contains(&c.values[0].to_lowercase()))
                }),
                "=" | "in" | "!=" => {
                    let equal = any(&|v| c.values.iter().any(|s| equals(v, s)));
                    if c.op == "!=" { !equal } else { equal }
                }
                _ => false,
            };
            if !yes {
                return false;
            }
        }
        self.text_contains
            .as_ref()
            .is_none_or(|s| body.to_string().to_lowercase().contains(&s.to_lowercase()))
            && self.subject.as_ref().is_none_or(|s| {
                self.subject_from
                    .as_ref()
                    .and_then(|path| field(body, &headers, path))
                    .and_then(scalar)
                    .is_some_and(|v| {
                        !v.is_empty()
                            && v.encode_utf16().count() <= 256
                            && v.to_lowercase() == s.to_lowercase()
                    })
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn predicates_compare_typed_fields_arrays_presence_and_subjects() {
        let body = json!({"items":[{"labels":["Review","release"],"count":3,"code":"003"}],"nullable":null,"subject":"Nightly"});
        let filter = |path: &str, op: &str, values: &[&str]| {
            Check::from_cli(
                None,
                Some(json!({"where":[{"path":path,"op":op,"values":values}]})),
            )
            .unwrap()
            .matches(&body)
        };
        assert!(filter("body.items[0].labels", "in", &["release", "urgent"]));
        assert!(filter("body.items[0].labels", "contains", &["VIE"]));
        assert!(filter("body.items[0].count", "=", &["3.0"]));
        assert!(!filter("body.items[0].code", "=", &["3"]));
        assert!(filter("body.nullable", "!exists", &[]));
        assert!(filter("body.missing", "!=", &["true"]));
        assert!(filter("headers", "exists", &[]));
        assert!(!filter("headers.authorization", "exists", &[]));
        let check=Check::from_cli(None,Some(json!({"where":[],"subjectFrom":"body.subject","subject":"NIGHTLY","textContains":"revieW","pick":["body.items[0]"]}))).unwrap();
        assert!(check.matches(&body));
        for f in [
            json!({"where":[{"path":"body.__proto__.x","op":"exists"}]}),
            json!({"textContains":null}),
            json!({"where":[{"path":"body.items[1000000]","op":"exists"}]}),
            json!({"where":[{"path":"body.subject","op":"in","values":[]}]}),
            json!({"unexpected":1}),
        ] {
            assert!(Check::from_cli(None, Some(f)).is_err());
        }
    }
}
