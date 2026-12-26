//! Only image IDs explicitly selected for a manual turn are delivered to its provider.
use super::{
    Provider, Uuid, attachments, db_err,
    files::Attached,
    invalid,
    steps::{self, Step},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use rusqlite::{Connection, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs,
    io::{self, Cursor, Write},
    path::{Path, PathBuf},
    process::Command,
};

const IMAGE_BYTES: u64 = 8 * 1024 * 1024;

struct Image {
    name: String,
    format: ImageFormat,
    bytes: Vec<u8>,
}

fn load(db: &Connection, chat: Uuid, id: Uuid, remaining: u64) -> io::Result<Image> {
    let item = attachments::get(db, chat, id)?;
    if !item.ready || item.size == 0 || item.size > remaining {
        return Err(invalid("Choose completed images totaling at most 8 MiB"));
    }
    let bytes = attachments::verified_bytes(db, &item)?;
    let format = match image::guess_format(&bytes) {
        Ok(f @ (ImageFormat::Jpeg | ImageFormat::Png)) => f,
        _ => return Err(invalid("Choose a PNG or JPEG image")),
    };
    Ok(Image {
        name: item.name,
        format,
        bytes,
    })
}

fn verify_pixels(image: &Image) -> io::Result<()> {
    check_image(&image.bytes, image.format)
}

pub(super) fn check_image(bytes: &[u8], format: ImageFormat) -> io::Result<()> {
    let mut limits = Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|_| invalid("Invalid image or image dimensions exceed the decoder limits"))?;
    Ok(())
}
impl super::Chats {
    pub fn attachment_preview(
        &self,
        chat: Uuid,
        id: Uuid,
        limit: u64,
    ) -> io::Result<(String, &'static str, Vec<u8>)> {
        let image = load(&self.db, chat, id, limit.min(attachments::MAX_BYTES))?;
        verify_pixels(&image)?;
        Ok((image.name, image.format.to_mime_type(), image.bytes))
    }
}

/// Those of the `files` that a preview can be made of.
pub(super) fn shown(db: &Connection, chat: Uuid, files: &[Attached]) -> io::Result<Vec<Uuid>> {
    let picture = |file: &&Attached| {
        let kind = Path::new(&file.name).extension().unwrap_or_default();
        ["png", "jpg", "jpeg"]
            .iter()
            .any(|suffix| kind.eq_ignore_ascii_case(suffix))
    };
    let mut ids = vec![];
    for file in files.iter().filter(picture) {
        // One can be gone from the chat, and is only named then.
        let fits = "SELECT EXISTS(SELECT 1 FROM chat_attachments
            WHERE id=? AND chat=? AND ready=1 AND size<=?)";
        let values = params![file.id.to_string(), chat.to_string(), IMAGE_BYTES];
        if db.query_row(fits, values, |r| r.get(0)).map_err(db_err)? {
            ids.push(file.id);
        }
    }
    Ok(ids)
}

pub(super) fn validate(db: &Connection, chat: Uuid, ids: &[Uuid]) -> io::Result<()> {
    if ids.len() > 4 || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
        return Err(invalid("Choose up to four different image attachments"));
    }
    let mut remaining = IMAGE_BYTES;
    for &id in ids {
        let image = load(db, chat, id, remaining)?;
        remaining -= image.bytes.len() as u64;
        verify_pixels(&image)?;
    }
    Ok(())
}

/// The room pictures the agent made leave for what the user attaches.
pub(super) const LEFT_FREE: u64 = 32 * 1024 * 1024;
/// How large all attachments may get before pictures of tools are not kept any more. There are far
/// more of them than of any others.
// shortcut: at the limit none is kept until chats are deleted, drop the oldest ones if that is
// ever reached.
const TOOLS_LIMIT: u64 = 1024 * 1024 * 1024;
/// The pictures of tools that are kept for one turn, those of its subagents among them. An agent
/// in a browser may get one back at each step.
const TURN_LIMIT: usize = 20;

/// Keeps the pictures the agent and its tools made in a turn with those of its messages. One that
/// cannot be kept is said to be so in its step and costs the turn nothing.
pub(super) fn keep(db: &Connection, turn: Uuid, steps: &mut [Step]) {
    let mut held = returned(steps);
    keep_in(db, turn, steps, &mut held);
}

fn returned(steps: &[Step]) -> usize {
    let own = |step: &Step| {
        step.agent
            .as_ref()
            .map_or(0, |agent| returned(&agent.steps))
    };
    steps.iter().map(|s| s.returned.len() + own(s)).sum()
}

fn keep_in(db: &Connection, turn: Uuid, steps: &mut [Step], held: &mut usize) {
    for step in steps {
        if let Some(agent) = &mut step.agent {
            keep_in(db, turn, &mut agent.steps, held);
        }
        // The file the agent opened is shown itself.
        let gave = std::mem::take(&mut step.gave).into_iter();
        for given in gave.filter(|_| step.viewed.is_none()) {
            let kept = if *held < TURN_LIMIT {
                store(db, turn, &given, "Tool image", true)
            } else {
                Err(invalid(&format!(
                    "Ruca keeps {TURN_LIMIT} images from tools for each turn."
                )))
            };
            match kept {
                Ok(id) => {
                    step.returned.push(id);
                    *held += 1;
                }
                Err(error) => step.withheld = Some(format!("Image not shown: {error}")),
            }
        }
        let Some(made) = step.made.take().filter(|_| step.image.is_none()) else {
            continue;
        };
        match store(db, turn, &made, "Generated image", false) {
            Ok(id) => step.image = Some(id),
            Err(error) => {
                step.action = steps::NO_PREVIEW.into();
                let saved = step.output.take().map(|path| format!("\n{path}"));
                step.output = Some(format!("{error}{}", saved.unwrap_or_default()));
            }
        }
    }
}

/// Keeps one picture that the agent made or that a tool gave back.
fn store(db: &Connection, turn: Uuid, made: &str, name: &str, of_tool: bool) -> io::Result<Uuid> {
    if made.len() as u64 > IMAGE_BYTES.div_ceil(3) * 4 {
        return Err(invalid("The image is larger than 8 MiB."));
    }
    let bytes = STANDARD
        .decode(made)
        .map_err(|_| invalid("The agent sent no readable image."))?;
    if !matches!(
        image::guess_format(&bytes),
        Ok(ImageFormat::Png | ImageFormat::Jpeg)
    ) {
        return Err(invalid("Only PNG or JPEG images can be shown."));
    }
    let suffix = attachments::temporary_image_suffix(&bytes)?;
    let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate).map_err(db_err)?;
    let chat: String = tx
        .query_row(
            "SELECT chat FROM turns WHERE session=?",
            [turn.to_string()],
            |r| r.get(0),
        )
        .map_err(db_err)?;
    let chat = chat.parse().map_err(io::Error::other)?;
    if of_tool && attachments::stored(&tx)? + bytes.len() as u64 > TOOLS_LIMIT {
        return Err(invalid(
            "The files in your chats take 1 GB, so Ruca keeps no more images of tools.",
        ));
    }
    if attachments::free(&tx)? < bytes.len() as u64 + LEFT_FREE {
        return Err(invalid(
            "The disk is nearly full, so Ruca did not keep the image. Free up disk space to see the next one.",
        ));
    }
    let id = attachments::store(&tx, chat, &format!("{name}{suffix}"), &bytes)?;
    tx.commit().map_err(db_err)?;
    Ok(id)
}

pub(super) struct ImageFiles {
    directory: PathBuf,
    paths: Vec<PathBuf>,
}
impl ImageFiles {
    pub(super) fn paths(&self) -> &[PathBuf] {
        &self.paths
    }
    pub(super) fn add_args(&self, command: &mut Command, flag: &str) {
        for path in &self.paths {
            command.arg(flag).arg(path);
        }
    }
}
impl Drop for ImageFiles {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.directory);
    }
}

pub(super) const DIRECTORY: &str = "provider-images";
pub(crate) fn cleanup(session_dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(session_dir.join(DIRECTORY)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub(super) enum Message {
    Stdin(String),
    Gemini(Vec<Value>),
}

/// A line of Claude's streamed input.
pub(super) fn user_message(content: Value) -> String {
    let message = json!({"type":"user","message":{"role":"user","content":content},"parent_tool_use_id":null});
    format!("{message}\n")
}

/// What is said to Claude. It runs a command only where a text begins with one, so the one at
/// `command` gets a text of its own.
pub(super) fn texts(prompt: &str, command: usize) -> Vec<Value> {
    let (front, said) = prompt.split_at(command);
    let front = Some(front.trim_end()).filter(|front| !front.is_empty());
    let texts = front.into_iter().chain([said]);
    texts
        .map(|text| json!({"type":"text","text":text}))
        .collect()
}

/// `prompt`: what the agent is told, and where in it a command for Claude begins, or 0.
pub(super) fn input(
    db: &Connection,
    chat: Uuid,
    provider: Provider,
    ids: &[Uuid],
    (prompt, command): (String, usize),
    session_dir: &Path,
) -> io::Result<(Message, Option<ImageFiles>)> {
    if ids.is_empty() {
        return Ok((Message::Stdin(prompt), None));
    }
    let mut files = match provider {
        Provider::Codex | Provider::OpenCode => {
            let directory = session_dir.join(DIRECTORY);
            crate::private::directory(&directory)?;
            Some(ImageFiles {
                directory,
                paths: vec![],
            })
        }
        _ => None,
    };
    let mut blocks = Vec::new();
    let mut remaining = IMAGE_BYTES;
    for &id in ids {
        let image = load(db, chat, id, remaining)?;
        remaining -= image.bytes.len() as u64;
        if let Some(files) = &mut files {
            let suffix = if image.format == ImageFormat::Png {
                "png"
            } else {
                "jpg"
            };
            let path = files.directory.join(format!("{id}.{suffix}"));
            let mut options = fs::File::options();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            options.open(&path)?.write_all(&image.bytes)?;
            files.paths.push(path);
        } else if matches!(provider, Provider::Gemini | Provider::Copilot) {
            blocks.push(
                json!({"type":"image","mimeType":image.format.to_mime_type(),
                "data":STANDARD.encode(image.bytes)}),
            );
        } else {
            blocks.push(json!({"type":"image", "source":{"type":"base64",
                "media_type":image.format.to_mime_type(), "data":STANDARD.encode(image.bytes)}}));
        }
    }
    if files.is_some() {
        Ok((Message::Stdin(prompt), files))
    } else {
        blocks.extend(texts(&prompt, command));
        if matches!(provider, Provider::Gemini | Provider::Copilot) {
            return Ok((Message::Gemini(blocks), None));
        }
        Ok((Message::Stdin(user_message(blocks.into())), None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    #[test]
    fn what_cannot_be_kept_of_a_made_picture_is_said_in_its_step_alone() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (chats, chat, turn) = turn(root.path())?;
        let png = png();
        let tell = |id: &str, made: &str| {
            let event = json!({"type":"item.completed","item":{"type":"image_generation",
                "id":id,"status":"completed","result":made,"saved_path":"/codex/a.png"}});
            let mut steps = vec![];
            steps::observe(&mut steps, Provider::Codex, &event, 1);
            keep(&chats.db, turn, &mut steps);
            steps.pop().unwrap()
        };
        let whole = tell("a", &png);
        assert!(whole.image.is_some() && whole.made.is_none());
        let large = "A".repeat(IMAGE_BYTES as usize * 4 / 3 + 8);
        let text = STANDARD.encode("<svg/>");
        for (made, why) in [
            (&*large, "8 MiB"),
            ("not base64", "readable"),
            (&*text, "PNG or JPEG"),
            (&png[..40], "Invalid image"),
        ] {
            let step = tell("b", made);
            assert_eq!((&*step.action, step.image), (steps::NO_PREVIEW, None));
            let said = step.output.unwrap();
            assert!(
                said.contains(why) && said.ends_with("\n/codex/a.png"),
                "{said}"
            );
        }
        assert_eq!(chats.attachments(chat)?.len(), 1);
        // The last of the disk is left to what the user attaches.
        attachments::DISK.set(Some(attachments::SPARE + LEFT_FREE));
        assert!(tell("c", &png).output.unwrap().contains("nearly full"));
        assert!(chats.attachment_start(chat, "mine.png", 9, None).is_ok());
        Ok(())
    }

    fn turn(root: &Path) -> io::Result<(crate::chat::Chats, Uuid, Uuid)> {
        let chats = Store::at(&root.join("profile"))?.chats()?;
        let (chat, turn) = (chats.create(root, Provider::Claude)?, Uuid::new_v4());
        chats
            .db
            .execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'','running',1)",
                [chat.to_string(), turn.to_string()],
            )
            .map_err(db_err)?;
        Ok((chats, chat, turn))
    }

    fn png() -> String {
        let mut png = Cursor::new(vec![]);
        let picture = image::RgbImage::new(4, 4);
        picture.write_to(&mut png, ImageFormat::Png).unwrap();
        STANDARD.encode(png.get_ref())
    }

    fn call(id: &str, tool: &str, input: Value, parent: Value) -> Value {
        json!({"type":"assistant","parent_tool_use_id":parent,"message":{"content":[
            {"type":"tool_use","id":id,"name":tool,"input":input}]}})
    }

    fn result(id: &str, data: &[&str], parent: Value) -> Value {
        let content: Vec<_> = data
            .iter()
            .map(|data| json!({"type":"image","source":{"type":"base64","media_type":"image/png","data":data}}))
            .collect();
        json!({"type":"user","parent_tool_use_id":parent,"message":{"content":[
            {"type":"tool_result","tool_use_id":id,"content":content}]}})
    }

    #[test]
    fn a_turn_keeps_a_limited_number_of_pictures_from_tools_with_its_subagents() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (chats, chat, turn) = turn(root.path())?;
        let (png, mut steps) = (png(), vec![]);
        let mut tell = |event: Value| {
            steps::observe(&mut steps, Provider::Claude, &event, 1);
            keep(&chats.db, turn, &mut steps);
            steps.clone()
        };
        let shot = |id: &str, parent: Value| call(id, "mcp__browser__shot", json!({}), parent);
        tell(shot("a", Value::Null));
        // The good one is kept, and the step says why the other is not.
        let steps = tell(result("a", &[&png, "not base64"], Value::Null));
        assert_eq!((steps[0].returned.len(), steps[0].gave.len()), (1, 0));
        let why = steps[0].withheld.as_deref().unwrap();
        assert!(why.starts_with("Image not shown: ") && why.contains("readable"));
        // Told again, it is not kept again.
        let again = tell(result("a", &[&png], Value::Null));
        assert_eq!(again[0].returned, steps[0].returned);
        // One the agent read is the file itself.
        tell(call(
            "r",
            "Read",
            json!({"file_path":"/w/a.png"}),
            Value::Null,
        ));
        let steps = tell(result("r", &[&png], Value::Null));
        assert!(steps[1].returned.is_empty() && steps[1].withheld.is_none());
        assert_eq!(chats.attachments(chat)?.len(), 1);

        tell(call(
            "s",
            "Task",
            json!({"description":"Look"}),
            Value::Null,
        ));
        for index in 0..TURN_LIMIT {
            let id = format!("b{index}");
            tell(shot(&id, json!("s")));
            tell(result(&id, &[&png], json!("s")));
        }
        tell(shot("c", Value::Null));
        let steps = tell(result("c", &[&png], Value::Null));
        let inner = &steps[2].agent.as_ref().unwrap().steps;
        let kept = inner.iter().filter(|step| step.returned.len() == 1);
        assert_eq!(kept.count(), TURN_LIMIT - 1);
        for step in [inner.last().unwrap(), &steps[3]] {
            assert!(step.returned.is_empty());
            assert!(step.withheld.as_deref().unwrap().contains("20 images"));
        }
        assert_eq!(chats.attachments(chat)?.len(), TURN_LIMIT);
        assert!(
            chats
                .attachments(chat)?
                .iter()
                .all(|a| a.name == "Tool image.png")
        );
        // Neither field is in a step from before.
        let old: Step = serde_json::from_value(json!({"action":"Read","target":"a.rs"}))?;
        assert!(old.returned.is_empty() && old.withheld.is_none());
        Ok(())
    }

    #[test]
    fn pictures_of_tools_stop_before_those_the_agent_makes() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let (chats, _, turn) = turn(root.path())?;
        attachments::DISK.set(Some(u64::MAX));
        let large = "INSERT INTO chat_attachments(id,chat,name,size,received,ready,updated) VALUES('x','','a',?1,?1,1,0)";
        chats.db.execute(large, [TOOLS_LIMIT]).map_err(db_err)?;
        let error = store(&chats.db, turn, &png(), "Tool image", true).unwrap_err();
        assert!(error.to_string().contains("1 GB"), "{error}");
        store(&chats.db, turn, &png(), "Generated image", false)?;
        Ok(())
    }
}
