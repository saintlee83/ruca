//! How a language is commented, quoted and indented, as Orca's editor has it.
use super::Path;

#[derive(Clone, Copy)]
pub(super) struct Language {
    pub line: Option<&'static str>,
    /// Only for a language without a line comment.
    pub block: Option<[&'static str; 2]>,
    /// The quotes that close themselves, and those that go around a selection.
    pub quotes: &'static str,
    pub around: &'static str,
    /// What a line starts with whose `:` at its end opens a block. An empty list is any line.
    colon: Option<&'static [&'static str]>,
    /// Its files are indented with tabs, whatever is in them.
    pub tabs: bool,
    /// How wide one step is in a file that does not tell.
    pub size: usize,
}

const ALL: &str = "\"'`";
const PLAIN: Language = Language {
    line: None,
    block: None,
    quotes: "",
    around: ALL,
    colon: None,
    tabs: false,
    // Orca's `tabSize`.
    size: 2,
};
const QUOTED: Language = Language {
    quotes: "\"'",
    around: "\"'",
    ..PLAIN
};
const SLASHES: Language = Language {
    line: Some("//"),
    ..QUOTED
};
const HASH: Language = Language {
    line: Some("#"),
    ..QUOTED
};
const MARKUP: Language = Language {
    block: Some(["<!--", "-->"]),
    ..QUOTED
};
const PYTHON: &[&str] = &[
    "def", "class", "for", "if", "elif", "else", "while", "try", "with", "finally", "except",
    "async", "match", "case",
];

impl Language {
    pub fn of(path: &Path) -> Self {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let name = name.trim_start_matches('.').to_ascii_lowercase();
        let first = name.split('.').next().unwrap_or_default();
        let last = name.rsplit('.').next().unwrap_or_default();
        // `Dockerfile.dev` and `.env.local` are told by how they begin.
        let begins = matches!(first, "dockerfile" | "makefile" | "cmakelists" | "env");
        Self::named(last)
            .or_else(|| Self::named(first).filter(|_| begins))
            .unwrap_or(PLAIN)
    }

    fn named(kind: &str) -> Option<Self> {
        Some(match kind {
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" => Language {
                quotes: ALL,
                around: ALL,
                ..SLASHES
            },
            "json" | "jsonc" => Language {
                quotes: "\"",
                ..SLASHES
            },
            "json5" | "scala" | "dart" | "proto" | "groovy" | "gradle" | "less" | "scss"
            | "sol" | "typ" => SLASHES,
            "rs" => Language {
                quotes: "\"",
                size: 4,
                ..SLASHES
            },
            "c" | "h" | "cc" | "cpp" | "cxx" | "hh" | "hpp" | "hxx" | "m" | "mm" | "cs"
            | "java" | "kt" | "kts" | "php" | "zig" | "swift" => Language { size: 4, ..SLASHES },
            "go" | "mod" => Language {
                quotes: ALL,
                around: ALL,
                tabs: true,
                size: 4,
                ..SLASHES
            },
            "sh" | "bash" | "zsh" | "ksh" | "fish" | "bashrc" | "zshrc" | "profile" => Language {
                quotes: ALL,
                around: ALL,
                ..HASH
            },
            "toml" | "ini" | "cfg" | "conf" | "properties" | "env" | "editorconfig"
            | "gitconfig" | "gitattributes" | "gitignore" | "dockerignore" | "dockerfile"
            | "cmake" | "cmakelists" | "justfile" | "rb" | "gemfile" | "rakefile" | "podfile"
            | "r" | "pl" | "pm" | "ex" | "exs" | "jl" | "nim" | "graphql" | "gql" | "tf"
            | "tfvars" | "hcl" | "ps1" => HASH,
            "py" | "pyi" | "pyw" => Language {
                colon: Some(PYTHON),
                size: 4,
                ..HASH
            },
            "yaml" | "yml" => Language {
                colon: Some(&[]),
                ..HASH
            },
            "makefile" | "gnumakefile" | "make" | "mk" | "mak" => Language {
                tabs: true,
                size: 4,
                ..HASH
            },
            "sql" | "lua" => Language {
                line: Some("--"),
                ..QUOTED
            },
            "bat" | "cmd" => Language {
                line: Some("REM"),
                ..QUOTED
            },
            "css" => Language {
                block: Some(["/*", "*/"]),
                ..QUOTED
            },
            "html" | "htm" | "xhtml" | "xml" | "svg" | "vue" | "svelte" | "astro" => MARKUP,
            "md" | "markdown" => Language {
                quotes: "",
                around: "`",
                ..MARKUP
            },
            "mdx" => Language {
                block: Some(["{/*", "*/}"]),
                around: "`",
                ..PLAIN
            },
            _ => return None,
        })
    }

    /// Whether the line after one that ends with `before` goes one step in.
    pub fn opens(&self, before: &str) -> bool {
        let before = before.trim();
        before.ends_with(['(', '[', '{'])
            || self.colon.is_some_and(|words| {
                let first = before.split(|c: char| !c.is_alphanumeric()).next();
                before.ends_with(':')
                    && (words.is_empty() || first.is_some_and(|first| words.contains(&first)))
            })
    }
}
