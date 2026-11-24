use clap::Args;
use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

#[derive(Args)]
pub struct Body {
    #[arg(long, conflicts_with = "body_file")]
    body: Option<String>,
    /// Read Markdown from a file. Use - for standard input.
    #[arg(long)]
    body_file: Option<PathBuf>,
}

impl Body {
    pub fn read_optional(self) -> io::Result<Option<String>> {
        if self.body.is_none() && self.body_file.is_none() {
            return Ok(None);
        }
        self.read().map(Some)
    }

    pub fn read(self) -> io::Result<String> {
        read_text(self.body, self.body_file)
    }
}

pub fn read_text(body: Option<String>, file: Option<PathBuf>) -> io::Result<String> {
    let Some(path) = file else {
        return Ok(body.unwrap_or_default());
    };
    let reader: Box<dyn Read> = if path == Path::new("-") {
        Box::new(io::stdin().lock())
    } else {
        Box::new(File::open(path)?)
    };
    let mut bytes = Vec::new();
    reader
        .take(orca_workspace::github::MAX_REVIEW_BODY as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > orca_workspace::github::MAX_REVIEW_BODY {
        return Err(io::Error::other("Body exceeds 64 KiB"));
    }
    String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}
