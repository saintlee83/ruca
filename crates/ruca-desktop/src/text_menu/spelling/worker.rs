//! A dedicated local checker owns all native handles. Painting a draft
//! only consults the bounded cache and submits a nonblocking batch.
use eframe::egui::Id;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError},
};

const HISTORY: usize = 512;
const BATCH: usize = 128;

pub(super) trait Dictionary {
    fn language(&self) -> &str;
    /// None means the checker failed, not that the spelling was wrong.
    fn wrong(&mut self, word: &str) -> Option<bool>;
}

type Request = Vec<(Id, String)>;

enum Reply {
    Ready(String),
    Checked(Vec<(Id, bool)>),
    Missing,
}

pub(super) struct Worker {
    send: SyncSender<Request>,
    replies: Receiver<Reply>,
    ready: Option<String>,
    missing: bool,
    waiting: HashSet<Id>,
    known: HashMap<Id, bool>,
    order: VecDeque<Id>,
}

impl Worker {
    pub(super) fn start<D: Dictionary + 'static>(
        open: impl FnOnce() -> Option<D> + Send + 'static,
    ) -> Self {
        let (send, requests) = mpsc::sync_channel::<Request>(2);
        let (tell, replies) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("local-spelling".into())
            .spawn(move || {
                // Construct and release the dictionary on this thread, including
                // the Windows COM apartment. Nothing native crosses the channel.
                let Some(mut dictionary) = open() else {
                    let _ = tell.send(Reply::Missing);
                    return;
                };
                if tell
                    .send(Reply::Ready(dictionary.language().to_owned()))
                    .is_err()
                {
                    return;
                }
                for words in requests {
                    let mut results = Vec::with_capacity(words.len());
                    for (id, word) in words {
                        let Some(wrong) = dictionary.wrong(&word) else {
                            let _ = tell.send(Reply::Missing);
                            return;
                        };
                        results.push((id, wrong));
                    }
                    if tell.send(Reply::Checked(results)).is_err() {
                        break;
                    }
                }
            });
        Self {
            send,
            replies,
            ready: None,
            missing: thread.is_err(),
            waiting: HashSet::new(),
            known: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    fn accept(&mut self, reply: Reply) {
        match reply {
            Reply::Ready(language) => self.ready = Some(language),
            Reply::Checked(results) => {
                for (id, wrong) in results {
                    self.waiting.remove(&id);
                    if self.known.insert(id, wrong).is_none() {
                        self.order.push_back(id);
                    }
                }
                while self.order.len() > HISTORY {
                    if let Some(old) = self.order.pop_front() {
                        self.known.remove(&old);
                    }
                }
            }
            Reply::Missing => {
                self.missing = true;
                self.ready = None;
                self.known.clear();
                self.waiting.clear();
                self.order.clear();
            }
        }
    }

    fn poll(&mut self) {
        while !self.missing {
            match self.replies.try_recv() {
                Ok(reply) => self.accept(reply),
                Err(TryRecvError::Disconnected) => self.accept(Reply::Missing),
                Err(TryRecvError::Empty) => break,
            }
        }
    }

    pub(super) fn pending(&self) -> bool {
        !self.missing && (self.ready.is_none() || !self.waiting.is_empty())
    }

    pub(super) fn status(&mut self) -> (bool, String) {
        self.poll();
        if let Some(language) = &self.ready {
            return (
                true,
                format!(
                    "Use the local {language} dictionary. Ruca underlines words in the message box and leaves your text unchanged."
                ),
            );
        }
        let unavailable = if cfg!(windows) {
            "No Windows spelling dictionary is available for your preferred languages."
        } else {
            "No supported Hunspell 1.7 library and UTF-8 dictionary are available for your language."
        };
        (
            false,
            if self.missing {
                unavailable.into()
            } else {
                "Checking for a local spelling dictionary…".into()
            },
        )
    }

    pub(super) fn check(&mut self, words: &[&str]) -> Vec<bool> {
        self.poll();
        let mut result = Vec::with_capacity(words.len());
        let mut batch = vec![];
        for &word in words {
            let id = Id::new(word);
            if let Some(&wrong) = self.known.get(&id) {
                result.push(wrong);
                continue;
            }
            result.push(false);
            if self.ready.is_some()
                && batch.len() < BATCH
                && self.waiting.len() < 2 * BATCH
                && self.waiting.insert(id)
            {
                batch.push((id, word.to_owned()));
            }
        }
        if !batch.is_empty()
            && let Err(TrySendError::Full(batch) | TrySendError::Disconnected(batch)) =
                self.send.try_send(batch)
        {
            // Retry when the previous batch is polled.
            for (id, _) in batch {
                self.waiting.remove(&id);
            }
        }
        result
    }
}

#[cfg(test)]
mod tests;
