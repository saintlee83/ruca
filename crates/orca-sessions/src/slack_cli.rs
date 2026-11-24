use clap::Subcommand;
use orca_sessions::{Store, Uuid};
use orca_workspace::slack::{Action, Slack, Thread};
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Command {
    /// Post a plain-text reply under the trigger's bound root message.
    Reply {
        trigger: Uuid,
        #[arg(
            long,
            required_unless_present = "text_file",
            conflicts_with = "text_file"
        )]
        text: Option<String>,
        /// Read UTF-8 from this file, or from stdin with -.
        #[arg(long)]
        text_file: Option<PathBuf>,
    },
    /// Add an emoji reaction to the message selected by the trigger.
    React { trigger: Uuid, emoji: String },
}
fn read_text(text: Option<String>, file: Option<&Path>) -> io::Result<String> {
    if let Some(s) = text {
        return Ok(s);
    }
    let file = file.ok_or_else(|| crate::webhook::invalid("Supply --text or --text-file"))?;
    let reader: Box<dyn Read> = if file == Path::new("-") {
        Box::new(io::stdin().lock())
    } else {
        Box::new(File::open(file)?)
    };
    let mut buf = Vec::new();
    reader.take(16001).read_to_end(&mut buf)?;
    if buf.len() > 16000 {
        return Err(crate::webhook::invalid(
            "Slack message exceeds 16000 UTF-8 bytes",
        ));
    }
    String::from_utf8(buf).map_err(|_| crate::webhook::invalid("Slack text must be UTF-8"))
}
fn target(store: &Store, trigger: Uuid, reply: bool) -> io::Result<Thread> {
    let kinds: &[&str] = if reply {
        &["message", "mentioned"]
    } else {
        &["message", "mentioned", "reaction"]
    };
    let t = crate::webhook::binding(store, trigger, "slack", kinds)?;
    if !t.enabled {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "The Slack trigger is disabled",
        ));
    }
    Thread::from_subject(t.subject.as_deref().unwrap_or(""))
}
pub fn run(store: &Store, cmd: Command) -> io::Result<()> {
    let (trigger, value, reply) = match cmd {
        Command::Reply {
            trigger,
            text,
            text_file,
        } => (trigger, read_text(text, text_file.as_deref())?, true),
        Command::React { trigger, emoji } => (trigger, emoji, false),
    };
    let bound = target(store, trigger, reply)?;
    let action = if reply {
        Action::Reply(&value)
    } else {
        Action::React(&value)
    };
    let receipt = Slack::from_env()?.deliver(&bound, action, || {
        if target(store, trigger, reply)? != bound {
            return Err(crate::webhook::invalid(
                "The Slack trigger changed during preflight",
            ));
        }
        Ok(())
    })?;
    println!("{}", serde_json::to_string(&receipt)?);
    Ok(())
}
