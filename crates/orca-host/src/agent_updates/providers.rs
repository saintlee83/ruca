use semver::Version;
use serde_json::{Value, json};
use std::path::Path;

pub(super) const AGENTS: [&str; 17] = [
    "claude",
    "codex",
    "grok",
    "opencode",
    "opencode2",
    "omp",
    "copilot",
    "kimi",
    "cursor",
    "hermes",
    "goose",
    "aug",
    "kilo",
    "mimo-code",
    "qwen-code",
    "devin",
    "codebuddy",
];

pub(super) fn launcher(agent: &str) -> &str {
    match agent {
        "cursor" => "cursor-agent",
        "aug" => "auggie",
        "mimo-code" => "mimo",
        "qwen-code" => "qwen",
        name => name,
    }
}
pub(super) enum Plan {
    Run(&'static [&'static str]),
    Manual(String),
}
impl Plan {
    pub(super) fn display(&self, agent: &str) -> String {
        match self {
            Self::Run(args) => format!("{} {}", launcher(agent), args.join(" ")),
            Self::Manual(text) => text.clone(),
        }
    }
}
fn brew(path: &str, name: &str) -> Option<String> {
    let parts: Vec<_> = path.split('/').collect();
    parts.windows(2).find_map(|pair| match pair {
        ["Cellar", n] if *n == name => Some(format!("brew upgrade {name}")),
        ["Caskroom", n] if *n == name => Some(format!("brew upgrade --cask {name}")),
        _ => None,
    })
}
pub(super) fn plan(agent: &str, v: &Version, path: &Path) -> Plan {
    let path = path.to_string_lossy().replace('\\', "/");
    let manual = match agent {
        "claude"
            if path
                .to_ascii_lowercase()
                .contains("/microsoft/winget/packages/anthropic.claudecode_") =>
        {
            Some("winget upgrade Anthropic.ClaudeCode".into())
        }
        "claude" => brew(&path, "claude-code@latest"),
        "codex" if v.cmp_precedence(&Version::new(0, 126, 0)).is_lt() => Some(
            brew(&path, "codex").unwrap_or_else(|| "npm install -g @openai/codex@latest".into()),
        ),
        "qwen-code" => brew(&path, "qwen-code").or_else(|| {
            (v.cmp_precedence(&Version::new(0, 20, 0)).is_lt())
                .then(|| "npm install -g @qwen-code/qwen-code@latest".into())
        }),
        "kimi" => brew(&path, "kimi-code").or_else(|| {
            (v.cmp_precedence(&Version::new(2, 0, 0)).is_lt())
                .then(|| "https://moonshotai.github.io/kimi-code/".into())
        }),
        "devin" => Some("devin update".into()),
        "hermes" => Some("hermes update".into()),
        "aug" => Some("npm install -g @augmentcode/auggie@latest".into()),
        _ => None,
    };
    if let Some(command) = manual {
        return Plan::Manual(command);
    }
    Plan::Run(match agent {
        "opencode" | "opencode2" | "kilo" | "mimo-code" => &["upgrade"],
        "kimi" => &["update", "--yes"],
        _ => &["update"],
    })
}
pub(super) fn installed(agent: &str, text: &str) -> Option<Version> {
    if agent == "codex" {
        let lines: Vec<_> = text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let named: Vec<_> = lines
            .iter()
            .filter_map(|s| {
                s.split_once(char::is_whitespace)
                    .filter(|(n, _)| {
                        n.eq_ignore_ascii_case("codex") || n.eq_ignore_ascii_case("codex-cli")
                    })
                    .map(|(_, v)| v.trim())
            })
            .collect();
        let mut items = if named.is_empty() { lines } else { named }
            .into_iter()
            .map(|s| Version::parse(s.trim_start_matches('v')).ok());
        let version = items.next()??;
        return items
            .all(|v| v.as_ref() == Some(&version))
            .then_some(version);
    }
    for word in
        text.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '+' | '-' | '_'))
    {
        if let Ok(mut v) = Version::parse(word.trim_end_matches('.').trim_start_matches('v')) {
            if agent == "cursor" {
                v.pre = semver::Prerelease::EMPTY;
                v.build = semver::BuildMetadata::EMPTY;
            }
            return Some(v);
        }
    }
    None
}
pub(super) fn models(agent: &str, installed: &Version, latest: &Version) -> Vec<Value> {
    let rows: &[(&str, &str, &str)] = match agent {
        "claude" => &[
            ("claude-fable-5-2", "Fable 5.2", "2.1.321"),
            ("claude-haiku-5-5", "Haiku 5.5", "2.1.293"),
            ("claude-sonnet-5-5", "Sonnet 5.5", "2.1.284"),
            ("claude-opus-5-5", "Opus 5.5", "2.1.280"),
        ],
        "codex" => &[
            ("gpt-6.2-sol", "GPT-6.2-Sol", "0.169.1"),
            ("gpt-6.2-astra", "GPT-6.2-Astra", "0.169.1"),
            ("gpt-6.1-terra", "GPT-6.1 Terra", "0.165.0"),
            ("gpt-6-luna", "GPT-6-Luna", "0.156.1"),
        ],
        _ => &[],
    };
    rows.iter()
        .filter_map(|(id, name, min)| {
            let v = Version::parse(min).ok()?;
            (installed.cmp_precedence(&v).is_lt() && !latest.cmp_precedence(&v).is_lt())
                .then(|| json!({"id":id,"name":name,"minVersion":min}))
        })
        .collect()
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub(super) enum Source {
    Npm(&'static str),
    Github(&'static str, &'static str),
    Registry(&'static str),
    Claude(&'static str),
}
impl Source {
    pub(super) fn for_agent(agent: &str, v: &Version, channel: &'static str) -> Self {
        match agent {
            "codex" => Self::Github("openai/codex", "rust-v"),
            "hermes" => Self::Github("NousResearch/hermes-agent", "v"),
            "goose" => Self::Github("aaif-goose/goose", "v"),
            "claude" => Self::Claude(channel),
            "cursor" => Self::Registry("cursor"),
            "devin" => Self::Registry("devin"),
            a => Self::Npm(match a {
                "grok" => "@xai-official/grok",
                "opencode" if v.major < 2 => "opencode-ai",
                "opencode" | "opencode2" => "@opencode/cli",
                "omp" => "@oh-my-pi/pi-coding-agent",
                "copilot" => "@github/copilot",
                "kimi" => "@moonshot-ai/kimi-code",
                "aug" => "@augmentcode/auggie",
                "kilo" => "@kilocode/cli",
                "mimo-code" => "@mimo-ai/cli",
                "qwen-code" => "@qwen-code/qwen-code",
                "codebuddy" => "@tencent-ai/codebuddy-code",
                _ => unreachable!("validated provider"),
            }),
        }
    }
    pub(super) fn url(self) -> String {
        match self {
            Self::Npm(p) => format!(
                "https://registry.npmjs.org/{}/latest",
                p.replace('/', "%2f")
            ),
            Self::Github(repo, _) => format!("https://api.github.com/repos/{repo}/releases/latest"),
            Self::Registry(_) => {
                "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json".into()
            }
            Self::Claude(channel) => {
                format!("https://downloads.claude.ai/claude-code-releases/{channel}")
            }
        }
    }
    pub(super) fn decode(self, bytes: &[u8]) -> Option<Version> {
        if matches!(self, Self::Claude(_)) {
            return Version::parse(std::str::from_utf8(bytes).ok()?.trim()).ok();
        }
        let v: Value = serde_json::from_slice(bytes).ok()?;
        let raw = match self {
            Self::Github(_, prefix) => v["tag_name"].as_str()?.strip_prefix(prefix)?,
            Self::Npm(_) => v["version"].as_str()?,
            Self::Registry(id) => {
                v["agents"].as_array()?.iter().find(|r| r["id"] == id)?["version"].as_str()?
            }
            Self::Claude(_) => unreachable!(),
        };
        let version = Version::parse(raw).ok()?;
        (!matches!(self, Self::Github(..)) || (version.pre.is_empty() && version.build.is_empty()))
            .then_some(version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_catalog_commands_and_version_gates() {
        assert_eq!(AGENTS.len(), 17);
        for id in AGENTS {
            let version = Version::new(3, 0, 0);
            let rul = plan(id, &version, Path::new("/user/bin"));
            assert_eq!(
                matches!(rul, Plan::Run(_)),
                !matches!(id, "hermes" | "devin" | "aug")
            );
            assert!(
                Source::for_agent(id, &version, "latest")
                    .url()
                    .starts_with("https://")
            );
        }
        for (id, min) in [
            ("codex", "0.126.0"),
            ("qwen-code", "0.20.0"),
            ("kimi", "2.0.0"),
        ] {
            assert!(matches!(
                plan(
                    id,
                    &Version::parse(&format!("{min}-beta.1")).unwrap(),
                    Path::new("/bin")
                ),
                Plan::Manual(_)
            ));
            assert!(matches!(
                plan(id, &Version::parse(min).unwrap(), Path::new("/bin")),
                Plan::Run(_)
            ));
        }
        assert_eq!(
            plan(
                "qwen-code",
                &Version::new(1, 0, 0),
                Path::new("/opt/Cellar/qwen-code/v/bin/qwen")
            )
            .display("qwen-code"),
            "brew upgrade qwen-code"
        );
        assert_eq!(
            plan(
                "claude",
                &Version::new(2, 0, 0),
                Path::new("/Caskroom/claude-code@latest/2/claude")
            )
            .display("claude"),
            "brew upgrade --cask claude-code@latest"
        );
        assert!(matches!(
            plan("kimi", &Version::new(2, 0, 0), Path::new("/bin")),
            Plan::Run(&["update", "--yes"])
        ));
        assert_eq!(
            installed("codex", "Warning: 9.9.9\ncodex-cli 0.169.1").unwrap(),
            Version::new(0, 169, 1)
        );
        assert!(installed("codex", "codex-cli 0.125.0\ncodex-cli 0.126.0").is_none());
        assert!(installed("qwen-code", "0.2.0.5").is_none());
        assert_eq!(
            installed("cursor", "2026.4.11-87aca").unwrap(),
            Version::new(2026, 4, 11)
        );
        assert_eq!(
            models("codex", &Version::new(0, 168, 0), &Version::new(0, 169, 1)).len(),
            2
        );
    }
    #[test]
    fn fixed_release_contracts_are_bounded_and_provider_specific() {
        let old = Version::new(1, 0, 0);
        assert_eq!(
            Source::for_agent("opencode", &old, "latest").url(),
            "https://registry.npmjs.org/opencode-ai/latest"
        );
        assert_eq!(
            Source::for_agent("opencode", &Version::new(2, 0, 0), "latest").url(),
            "https://registry.npmjs.org/@opencode%2fcli/latest"
        );
        let gh = Source::for_agent("codex", &old, "latest");
        assert_eq!(
            gh.decode(br#"{"tag_name":"rust-v1.0.0"}"#),
            Some(old.clone())
        );
        assert_eq!(gh.decode(br#"{"tag_name":"v1.0.0"}"#), None);
        assert_eq!(
            Source::Claude("stable").decode(b"1.0.0\n"),
            Some(old.clone())
        );
        assert_eq!(
            Source::Npm("a").decode(br#"{"version":"1.0.0"}"#),
            Some(old.clone())
        );
        assert_eq!(Source::Registry("devin").decode(br#"{"agents":[{"id":"cursor","version":"99.0.0"},{"id":"devin","version":"1.0.0"}]}"#),Some(old));
    }
}
