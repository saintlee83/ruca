//! The tool calls of a Gemini turn over its protocol: a call when it starts, or waits for approval,
//! and updates until it is done. Only its kind, a title, the files and what it showed are told, not
//! its input. The tool's name only begins the call's id.
use super::super::{
    edits::{self, Edit, Kind, Outcome},
    outputs::{self, Output},
    steps::{self, Step},
};
use serde_json::Value;
use std::collections::HashMap;

/// What the calls that have not ended told so far, by their ids. An update leaves out what did not
/// change. Only calls with a step are kept, and each part is cut as in a step.
#[derive(Default)]
pub(super) struct Calls(HashMap<String, Call>);

#[derive(Default)]
struct Call {
    /// The step of its title, which for a command is the command.
    title: Step,
    kind: String,
    /// The one file it is at, and the line. A call over several is told by its title.
    file: Option<String>,
    line: Option<u64>,
    output: Option<String>,
    /// All of that and the pictures it showed last, which are kept once it ended.
    all: Option<Output>,
    gave: Vec<String>,
    edit: Option<Edit>,
}

impl Calls {
    /// Keeps what an update adds to the turn's steps. Reports whether anything changed.
    pub(super) fn observe(&mut self, kept: &mut Vec<Step>, update: &Value, now: u64) -> bool {
        let begins = match update["sessionUpdate"].as_str() {
            Some("tool_call") => true,
            Some("tool_call_update") => false,
            _ => return false,
        };
        let failed = match update["status"].as_str() {
            Some("completed") => Some(false),
            Some("failed") => Some(true),
            _ => None,
        };
        let id = update["toolCallId"].as_str();
        let Some(id) = id.filter(|id| (1..=4096).contains(&id.len())) else {
            return false;
        };
        let before = kept.iter().find(|step| step.id.as_deref() == Some(id));
        // A call ends once.
        if before.is_some_and(|step| step.ended_ms.is_some()) {
            return false;
        }
        let before = before.cloned();
        let mut call = self.0.remove(id).unwrap_or_default();
        call.update(update, failed == Some(true));
        let told = call.step(failed);
        let step = Step {
            id: Some(id.to_owned()),
            started_ms: match &before {
                Some(step) => step.started_ms,
                // Told only at its end, nothing says when it began.
                None => (begins || failed.is_none()).then_some(now),
            },
            ended_ms: failed.map(|_| now),
            failed: failed == Some(true),
            gave: match failed {
                Some(_) => std::mem::take(&mut call.gave),
                None => vec![],
            },
            all: match (failed, &told.output) {
                (Some(_), Some(_)) => call.all.take(),
                _ => None,
            },
            server: id
                .split_once("__")
                .and_then(|(tool, _)| steps::gemini_server(tool)),
            ..told
        };
        let changed = before.as_ref() != Some(&step);
        if changed && !steps::merge(kept, vec![step]) {
            return false;
        }
        if failed.is_none() {
            self.0.insert(id.to_owned(), call);
        }
        changed
    }
}

impl Call {
    /// Takes the parts an update has. Each replaces what was told before.
    fn update(&mut self, update: &Value, failed: bool) {
        if let Some(title) = update["title"].as_str() {
            // The files that a message names, with all that Gemini has to say about reading them.
            let named = title
                .strip_prefix("Will attempt to read and concatenate files using patterns:\n")
                .and_then(|rest| rest.split_once("\n (within target directory:"))
                .map(|(names, _)| names.replace("`, `", ", "));
            self.title = steps::step("", named.as_deref().unwrap_or(title));
        }
        if let Some(kind) = update["kind"].as_str() {
            self.kind = steps::step("", kind).target;
        }
        if let Some(files) = update["locations"].as_array() {
            let one = match files.as_slice() {
                [one] => one,
                _ => &Value::Null,
            };
            self.file = one["path"].as_str().and_then(steps::whole_path);
            self.line = one["line"].as_u64().filter(|line| *line > 0);
        }
        if let Some(content) = update["content"].as_array() {
            self.gave = steps::pictures(&update["content"]);
            let text = content.iter().filter_map(|p| p["content"]["text"].as_str());
            (self.output, self.all) = outputs::printed(&text.collect::<Vec<_>>().join("\n"));
            // The words of a failure stand in place of the diff, but it is still that file's edit.
            let told = content.iter().find_map(edit);
            if told.is_some() || !failed {
                self.edit = told;
            }
        }
    }

    fn step(&self, failed: Option<bool>) -> Step {
        let (action, one_file) = match self.kind.as_str() {
            "read" => ("Read", true),
            "edit" => ("Edited", true),
            "delete" => ("Deleted", true),
            "search" => ("Searched", false),
            "execute" => ("Ran", false),
            "fetch" => ("Fetched", false),
            _ => ("Called", false),
        };
        let Some(mut edit) = self.edit.clone() else {
            let output = self.output.clone();
            let Some(file) = self.file.as_ref().filter(|_| one_file) else {
                return Step {
                    action: action.to_owned(),
                    output,
                    ..self.title.clone()
                };
            };
            return Step {
                output,
                path: Some(file.clone()),
                line: self.line,
                ..steps::step(action, steps::file_name(file))
            };
        };
        // Gemini's metadata calls any edit that leaves a file empty a deletion; the tool's kind
        // does not.
        if self.kind == "delete" {
            edit.kind = Kind::Deleted;
        }
        match failed {
            Some(true) => edit.settle(Outcome::Unsaid, true),
            settled => edit.landed = settled.is_some(),
        }
        let action = match edit.kind {
            Kind::Added => "Created",
            Kind::Deleted => "Deleted",
            Kind::Edited => "Edited",
        };
        Step {
            // The card says what a landed edit did.
            output: self.output.clone().filter(|_| !edit.landed),
            edit: Some(edit.clone()),
            ..steps::step(action, steps::file_name(&edit.path))
        }
    }
}

/// The change a part shows: the file's whole text before and after. A new file has no text before,
/// which is not the same as an empty one.
fn edit(part: &Value) -> Option<Edit> {
    let path = part["path"].as_str().filter(|path| edits::named(path))?;
    let new = part["newText"]
        .as_str()
        .filter(|_| part["type"] == "diff")?;
    let (kind, old) = match part["oldText"].as_str() {
        Some(old) => (Kind::Edited, old),
        None => (Kind::Added, ""),
    };
    Some(Edit::of(path, kind, edits::rewritten(old, new)))
}

#[cfg(test)]
mod tests;
