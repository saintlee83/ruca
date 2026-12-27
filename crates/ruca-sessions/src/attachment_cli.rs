use clap::Subcommand;
use ruca_sessions::{
    Uuid,
    chat::{
        Chats,
        attachments::{CHUNK, WRITE_CHUNK},
        files,
    },
};
use serde::Serialize;
use serde_json::json;
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Action {
    List {
        chat: Uuid,
    },
    /// Import a regular local file through the chunk protocol.
    Upload {
        chat: Uuid,
        file: PathBuf,
        #[arg(long)]
        sha256: Option<String>,
    },
    Start {
        chat: Uuid,
        #[arg(long)]
        name: String,
        #[arg(long)]
        size: u64,
        #[arg(long)]
        sha256: Option<String>,
    },
    /// Append up to 384 KiB from this file or stdin (-) at the given byte offset.
    Append {
        chat: Uuid,
        id: Uuid,
        #[arg(long)]
        offset: u64,
        file: PathBuf,
    },
    Commit {
        chat: Uuid,
        id: Uuid,
    },
    Abort {
        chat: Uuid,
        id: Uuid,
    },
    Remove {
        chat: Uuid,
        id: Uuid,
    },
    Read {
        chat: Uuid,
        id: Uuid,
        #[arg(long, default_value_t = 0)]
        offset: u64,
        #[arg(long, default_value_t = 65536)]
        length: usize,
        #[arg(long)]
        text: bool,
    },
}
fn output(v: impl Serialize) -> io::Result<()> {
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}
pub fn run(chats: &Chats, action: Action) -> io::Result<()> {
    match action {
        Action::List { chat } => output(chats.attachments(chat)?),
        Action::Start {
            chat,
            name,
            size,
            sha256,
        } => output(chats.attachment_start(chat, &name, size, sha256.as_deref())?),
        Action::Append {
            chat,
            id,
            offset,
            file,
        } => {
            let r: Box<dyn Read> = if file == Path::new("-") {
                Box::new(io::stdin().lock())
            } else {
                Box::new(File::open(file)?)
            };
            let mut part = Vec::new();
            r.take(WRITE_CHUNK as u64 + 1).read_to_end(&mut part)?;
            output(chats.attachment_append(chat, id, offset, &part)?)
        }
        Action::Upload { chat, file, sha256 } => {
            // Asked before it is opened, as a pipe without a writer would keep `open` waiting.
            if !file.metadata()?.is_file() {
                return Err(io::Error::other("Choose a regular attachment file"));
            }
            let mut input = File::open(&file)?;
            let m = input.metadata()?;
            let name = file
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| io::Error::other("Choose a UTF-8 filename"))?;
            let item = chats.attachment_start(chat, name, m.len(), sha256.as_deref())?;
            let upload = (|| {
                let mut offset = 0;
                let mut buf = vec![0; WRITE_CHUNK];
                loop {
                    let n = input.read(&mut buf)?;
                    if n == 0 || offset + n as u64 > m.len() {
                        offset += n as u64;
                        break;
                    }
                    chats.attachment_append(chat, item.id, offset, &buf[..n])?;
                    offset += n as u64;
                }
                let now = input.metadata()?;
                if offset != m.len() || now.len() != m.len() || now.modified()? != m.modified()? {
                    return Err(io::Error::other(
                        "The file changed while it was stored. Try again once nothing writes to it.",
                    ));
                }
                chats.attachment_commit(chat, item.id)
            })();
            if upload.is_err() {
                let _ = chats.remove_attachment(chat, item.id, true);
            }
            output(upload?)
        }
        Action::Commit { chat, id } => output(chats.attachment_commit(chat, id)?),
        Action::Abort { chat, id } => {
            chats.remove_attachment(chat, id, true)?;
            output(json!({"aborted":id}))
        }
        Action::Remove { chat, id } => {
            chats.remove_attachment(chat, id, false)?;
            output(json!({"removed":id}))
        }
        Action::Read {
            chat,
            id,
            offset,
            length,
            text,
        } => {
            let (item, bytes) = chats.read_attachment(chat, id, offset, length)?;
            let value = if text {
                let text = match std::str::from_utf8(&bytes) {
                    Ok(s) => s,
                    Err(e)
                        if e.error_len().is_none()
                            && e.valid_up_to() > 0
                            && offset + (bytes.len() as u64) < item.size =>
                    {
                        std::str::from_utf8(&bytes[..e.valid_up_to()]).expect("validated prefix")
                    }
                    Err(_) => {
                        return Err(io::Error::other(
                            "Range is not valid UTF-8. Use the previous text cursor or read bytes.",
                        ));
                    }
                };
                json!({"text":text,"nextOffset":offset+text.len() as u64,"size":item.size})
            } else {
                json!({"hex":hex::encode(&bytes),"nextOffset":offset+bytes.len() as u64,"size":item.size})
            };
            output(value)
        }
    }
}
pub fn with_text(
    chats: &Chats,
    chat: Uuid,
    mut prompt: String,
    ids: &[Uuid],
) -> io::Result<String> {
    if ids.len() > 16 {
        return Err(io::Error::other("Choose at most 16 text attachments"));
    }
    for id in ids {
        let (item, bytes) = chats.read_attachment(chat, *id, 0, CHUNK)?;
        if bytes.len() as u64 != item.size || bytes.contains(&0) {
            return Err(io::Error::other(
                "Only complete UTF-8 documents up to 64 KiB can be added to a prompt",
            ));
        }
        let s = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
        prompt.push_str("\n\nAttachment: ");
        prompt.push_str(&files::name(&item.name));
        prompt.push('\n');
        prompt.push_str(s);
        if prompt.len() > 128 * 1024 {
            return Err(io::Error::other("Prompt with attachments exceeds 128 KiB"));
        }
    }
    Ok(prompt)
}
