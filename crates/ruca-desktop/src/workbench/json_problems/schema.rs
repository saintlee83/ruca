//! JSON Schema under the same wavy lines as syntax errors. A file can name a
//! schema beside it but can never make the editor send a request by itself.
use super::{Problem, syntax};
use cap_std::{ambient_authority, fs::Dir};
use jsonschema::{PatternOptions, Validator};
use ruca_workspace::web_picture::Schema;
use serde_json::Value;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

const LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Source {
    File(PathBuf),
    Catalog(Schema),
    BuiltIn,
}

#[derive(Default, Clone)]
pub(super) struct Check {
    pub source: Option<Source>,
    pub error: Option<String>,
    /// An explicit download lasts only while the editor is in view.
    cached: Option<(Schema, Arc<Validator>)>,
}

pub(super) type Report = (Vec<Problem>, Check);

fn suggested(file: &Path) -> Option<Schema> {
    let name = file.file_name()?.to_str()?;
    if name.starts_with("tsconfig.") && name.ends_with(".json") {
        return Schema::named("tsconfig.json");
    }
    Schema::named(name.strip_prefix('.').unwrap_or(name))
}

fn source(path: &Path, data: &Value) -> Result<Option<Source>, &'static str> {
    let Some(declared) = data.get("$schema") else {
        return Ok(suggested(path).map(Source::Catalog));
    };
    let declared = declared
        .as_str()
        .ok_or("The $schema property needs a file name or address.")?;
    let declared = declared.strip_suffix('#').unwrap_or(declared);
    let uri = declared
        .strip_prefix("https://")
        .or_else(|| declared.strip_prefix("http://"));
    if let Some(uri) = uri {
        if matches!(
            uri,
            "json-schema.org/draft-04/schema"
                | "json-schema.org/draft-06/schema"
                | "json-schema.org/draft-07/schema"
                | "json-schema.org/draft/2019-09/schema"
                | "json-schema.org/draft/2020-12/schema"
        ) {
            return Ok(Some(Source::BuiltIn));
        }
        return Schema::named(declared)
            .map(Source::Catalog)
            .map(Some)
            .ok_or("Use a local JSON schema or a supported HTTPS address from SchemaStore.");
    }
    let local = path.parent().unwrap_or(Path::new("")).join(declared);
    if declared.contains([':', '\\', '?', '#'])
        || declared.chars().any(char::is_control)
        || !local.is_relative()
        || !local
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("json"))
    {
        return Err("Use a relative path to a JSON file in this workspace.");
    }
    Ok(Some(Source::File(local)))
}

fn local(root: Option<&Path>, name: &Path) -> io::Result<Vec<u8>> {
    let root = root.ok_or_else(|| io::Error::other("Open a workspace to read a local schema."))?;
    let dir = Dir::open_ambient_dir(root, ambient_authority())?;
    let path = dir.canonicalize(name)?;
    if crate::unsaved_files::secret(&path)
        || path
            .components()
            .any(|part| ruca_workspace::spelling::is_git(part.as_os_str()))
        || !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return Err(io::Error::other("Choose a regular workspace JSON schema."));
    }
    crate::document::read_file(&dir, &path, LIMIT)
}

/// Even when another dependency enables a resolver, the schema gets no file or
/// network access. References to definitions in the schema itself still work.
struct NoRequests;
impl jsonschema::Retrieve for NoRequests {
    fn retrieve(
        &self,
        _: &jsonschema::Uri<String>,
    ) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
        Err("This schema refers to another file or address.".into())
    }
}

fn compile(bytes: &[u8]) -> io::Result<Arc<Validator>> {
    let invalid = || {
        io::Error::other(
            "Use a valid JSON schema up to 2 MiB with references inside the same file.",
        )
    };
    if bytes.len() > LIMIT {
        return Err(invalid());
    }
    let schema: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    let pattern = PatternOptions::fancy_regex()
        .backtrack_limit(100_000)
        .size_limit(1 << 20)
        .dfa_size_limit(1 << 20);
    jsonschema::options()
        .with_retriever(NoRequests)
        .with_pattern_options(pattern)
        .build(&schema)
        .map(Arc::new)
        .map_err(|_| invalid())
}

impl Check {
    pub fn pending(&self) -> Option<Schema> {
        if let Some(Source::Catalog(schema)) = self.source
            && !self
                .cached
                .as_ref()
                .is_some_and(|(from, _)| *from == schema)
        {
            Some(schema)
        } else {
            None
        }
    }

    fn validate(
        &mut self,
        data: &Value,
        text: &str,
        root: Option<&Path>,
        download: Option<Schema>,
        found: &mut Vec<Problem>,
    ) -> io::Result<()> {
        match self.source.as_ref() {
            Some(Source::File(path)) => {
                let bytes = local(root, path).map_err(|_| {
                    io::Error::other("Could not read this schema. Choose a regular JSON file inside the workspace, up to 2 MiB.")
                })?;
                let validator = compile(&bytes)?;
                collect(validator.iter_errors(data), text, found);
            }
            Some(Source::BuiltIn) => {
                let validator = jsonschema::meta::validator_for(data)
                    .map_err(|_| io::Error::other("Unrecognized schema version."))?;
                collect(validator.iter_errors(data), text, found);
            }
            Some(Source::Catalog(schema)) => {
                if Some(*schema) == download {
                    self.cached = Some((*schema, compile(&schema.fetch()?)?));
                }
                if let Some((from, validator)) = &self.cached
                    && from == schema
                {
                    collect(validator.iter_errors(data), text, found);
                }
            }
            None => {}
        }
        Ok(())
    }
}

fn collect(errors: jsonschema::ErrorIterator<'_>, text: &str, found: &mut Vec<Problem>) {
    let mut wanted = HashMap::new();
    let errors: Vec<_> = errors
        .take(syntax::MOST.saturating_sub(found.len()))
        .map(|error| {
            let path = error.instance_path().as_str().to_owned();
            wanted.insert(path.clone(), 0..0);
            let detail = error
                .masked_with("This value")
                .to_string()
                .chars()
                .filter(|c| !c.is_control())
                .take(384)
                .collect::<String>();
            (path, detail)
        })
        .collect();
    if errors.is_empty() {
        return;
    }
    syntax::locate(text, &mut wanted);
    for (pointer, detail) in errors {
        let at = wanted[&pointer].clone();
        if !at.is_empty() {
            found.push(Problem {
                at,
                warning: false,
                message: "Schema",
                detail: Some(detail),
            });
        }
    }
    found.sort_by_key(|p| p.at.start);
}

pub(super) fn read(
    text: &str,
    comments: bool,
    root: Option<&Path>,
    path: &Path,
    before: Check,
    download: Option<Schema>,
) -> Report {
    let mut found = syntax::problems(text, comments);
    let mut next = Check {
        cached: before.cached,
        ..Default::default()
    };
    if text.len() > LIMIT && (suggested(path).is_some() || text.contains("\"$schema\"")) {
        next.error = Some("Schema checking is available for JSON documents up to 2 MiB.".into());
    }
    if found.iter().any(|p| !p.warning) || text.len() > LIMIT || found.len() >= syntax::MOST {
        return (found, next);
    }
    let plain = comments.then(|| syntax::without_comments(text));
    let Ok(value) = serde_json::from_str::<Value>(plain.as_deref().unwrap_or(text)) else {
        if suggested(path).is_some() || text.contains("\"$schema\"") {
            next.error=Some("Schema checking could not parse this document. Check the nesting depth and number sizes.".into());
        }
        return (found, next);
    };
    match source(path, &value) {
        Ok(source) => {
            next.source = source;
            if let Err(error) = next.validate(&value, text, root, download, &mut found) {
                next.error = Some(error.to_string());
            }
        }
        Err(why) => next.error = Some(why.to_owned()),
    }
    (found, next)
}

#[cfg(test)]
mod tests;
