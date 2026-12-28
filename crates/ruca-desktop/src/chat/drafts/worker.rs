//! One background writer per enabled window. Each editor keeps its own
//! revision, including two views of the same conversation in a split.

use super::{
    Key,
    db::{Database, Error},
};
use eframe::egui::Context;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const QUIET: Duration = Duration::from_millis(250);

#[derive(Default)]
struct Head {
    version: Option<String>,
    incoming: Option<String>,
    loaded: bool,
    error: Option<Error>,
}

struct Binding {
    key: Key,
    head: Mutex<Head>,
}

struct Pending {
    binding: Arc<Binding>,
    body: String,
    due: Instant,
}

enum Message {
    Load(Arc<Binding>),
    Write(Arc<Binding>, Option<String>),
    Finish {
        erase: bool,
    },
    #[cfg(test)]
    Flush(Sender<()>),
}

#[derive(Default)]
struct Status {
    stopped: AtomicBool,
    revoked: AtomicBool,
    failed: AtomicBool,
    /// The versions of texts that one of several editors in this window took.
    taken: Mutex<HashSet<String>>,
    sending: Mutex<usize>,
    idle: Condvar,
}

#[derive(Clone)]
pub(super) struct Client {
    tx: Sender<Message>,
    status: Arc<Status>,
}

#[derive(Clone)]
pub(super) struct Record {
    client: Client,
    binding: Arc<Binding>,
}

impl Client {
    pub fn open(&self, key: Key) -> Record {
        let binding = Arc::new(Binding {
            key,
            head: Mutex::new(Head::default()),
        });
        if self.tx.send(Message::Load(binding.clone())).is_err() {
            self.status.failed.store(true, Ordering::Release);
        }
        Record {
            client: self.clone(),
            binding,
        }
    }

    pub fn failed(&self) -> bool {
        self.status.failed.load(Ordering::Acquire)
    }
    pub fn revoked(&self) -> bool {
        self.status.revoked.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub fn flush(&self) {
        let (ack, done) = mpsc::channel();
        self.tx.send(Message::Flush(ack)).unwrap();
        done.recv_timeout(Duration::from_secs(60)).unwrap();
    }
}

impl Record {
    pub fn matches(&self, client: &Client, key: Key) -> bool {
        self.binding.key == key && Arc::ptr_eq(&self.client.status, &client.status)
    }

    pub fn scope(&self) -> String {
        let key = self.binding.key.0;
        key.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub fn take(&self, empty: bool) -> Option<String> {
        if self.client.failed() || self.client.revoked() {
            // Keep the unread snapshot as a guard against blind replacement.
            return None;
        }
        let mut head = self.binding.head.lock().unwrap();
        let text = head.incoming.take()?;
        if !empty || head.error.is_some() {
            head.error = Some(Error::Changed);
            return None;
        }
        Some(text)
    }

    /// The same for a text that several panes read, and only the first may have.
    pub fn take_once(&self) -> Option<String> {
        let text = self.take(true)?;
        let version = self.binding.head.lock().unwrap().version.clone()?;
        let mut taken = self.client.status.taken.lock().unwrap();
        taken.insert(version).then_some(text)
    }

    /// Whether a saved text waits to be taken, or may still come.
    pub fn unread(&self) -> bool {
        let head = self.binding.head.lock().unwrap();
        !head.loaded || head.incoming.is_some()
    }

    pub fn error(&self) -> Option<Error> {
        if self.client.failed() {
            return Some(Error::Unavailable);
        }
        self.binding.head.lock().unwrap().error
    }

    pub fn write(&self, body: Option<&str>) {
        if self.client.status.stopped.load(Ordering::Acquire) {
            return;
        }
        if self
            .client
            .tx
            .send(Message::Write(
                self.binding.clone(),
                body.map(str::to_owned),
            ))
            .is_err()
        {
            self.client.status.failed.store(true, Ordering::Release);
        }
    }

    /// Keep shutdown from racing the local send/queue admission receipt.
    /// No provider reply is awaited.
    pub fn ticket(&self) -> Ticket {
        *self.client.status.sending.lock().unwrap() += 1;
        Ticket(self.clone())
    }
}

pub(crate) struct Ticket(Record);
impl Ticket {
    pub fn accepted(&self) {
        self.0.write(None);
    }
}
impl Drop for Ticket {
    fn drop(&mut self) {
        let status = &self.0.client.status;
        let mut active = status.sending.lock().unwrap();
        *active -= 1;
        status.idle.notify_all();
    }
}

pub(super) struct Worker {
    pub client: Client,
    thread: JoinHandle<bool>,
}

impl Worker {
    pub fn start(ctx: &Context, profile: &Path, explicit: bool) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let status = Arc::new(Status::default());
        let client = Client {
            tx,
            status: status.clone(),
        };
        let profile = profile.to_owned();
        let ctx = ctx.clone();
        let thread = thread::Builder::new()
            .name("chat-drafts".into())
            .spawn(move || {
                let db = Database::start(&profile, explicit);
                if let Err(error) = db.as_ref() {
                    match error {
                        Error::Disabled => status.revoked.store(true, Ordering::Release),
                        _ => status.failed.store(true, Ordering::Release),
                    }
                    ctx.request_repaint();
                }
                Writer {
                    ctx,
                    profile,
                    db: db.ok(),
                    pending: HashMap::new(),
                    status,
                }
                .run(rx)
            })?;
        Ok(Self { client, thread })
    }

    pub fn finish(self, erase: bool) -> bool {
        let status = &self.client.status;
        if !erase {
            let active = status.sending.lock().unwrap();
            drop(status.idle.wait_while(active, |n| *n > 0).unwrap());
        }
        status.stopped.store(true, Ordering::Release);
        let _ = self.client.tx.send(Message::Finish { erase });
        self.thread.join().unwrap_or(false)
    }
}

struct Writer {
    ctx: Context,
    profile: PathBuf,
    db: Option<Database>,
    pending: HashMap<Key, Pending>,
    status: Arc<Status>,
}

impl Writer {
    fn report(&self, binding: &Binding, err: Error) {
        binding.head.lock().unwrap().error = Some(err);
        match err {
            Error::Disabled => self.status.revoked.store(true, Ordering::Release),
            // A failed removal is still relevant when its editor has closed.
            Error::Unavailable => self.status.failed.store(true, Ordering::Release),
            Error::Changed => (),
        }
        self.ctx.request_repaint();
    }

    fn load(&mut self, binding: &Binding) {
        self.flush(binding.key);
        let Some(db) = &mut self.db else {
            return;
        };
        match db.read(binding.key) {
            Ok(snapshot) => {
                let mut head = binding.head.lock().unwrap();
                head.version = snapshot.version;
                head.incoming = snapshot.body;
                head.loaded = true;
                drop(head);
                self.ctx.request_repaint();
            }
            Err(err) => self.report(binding, err),
        }
    }

    fn write(&mut self, binding: &Binding, body: Option<&str>) {
        let Some(db) = &mut self.db else {
            return;
        };
        let version = {
            let head = binding.head.lock().unwrap();
            // A transient failed edit must not strand an earlier revision
            // after a later successful send. The same version check applies.
            let retry_clear =
                body.is_none() && head.error == Some(Error::Unavailable) && head.version.is_some();
            if head.error.is_some() && !retry_clear {
                return;
            }
            if head.incoming.is_some() {
                drop(head);
                self.report(binding, Error::Changed);
                return;
            }
            head.version.clone()
        };
        match db.change(binding.key, version.as_deref(), body) {
            Ok(version) => {
                let mut head = binding.head.lock().unwrap();
                head.version = Some(version);
                head.error = None;
            }
            Err(err) => self.report(binding, err),
        }
    }

    fn flush(&mut self, key: Key) {
        if let Some(pending) = self.pending.remove(&key) {
            self.write(&pending.binding, Some(&pending.body));
        }
    }

    fn due(&mut self, all: bool) {
        let now = Instant::now();
        let keys: Vec<_> = self
            .pending
            .iter()
            .filter(|(_, p)| all || p.due <= now)
            .map(|(&key, _)| key)
            .collect();
        for key in keys {
            self.flush(key);
        }
    }

    fn change(&mut self, binding: Arc<Binding>, body: Option<String>) {
        let key = binding.key;
        if self
            .pending
            .get(&key)
            .is_some_and(|p| !Arc::ptr_eq(&p.binding, &binding))
        {
            self.flush(key);
        }
        if let Some(body) = body {
            self.pending.insert(
                key,
                Pending {
                    binding,
                    body,
                    due: Instant::now() + QUIET,
                },
            );
        } else {
            self.pending.remove(&key);
            self.write(&binding, None);
        }
    }

    fn run(mut self, rx: Receiver<Message>) -> bool {
        loop {
            self.due(false);
            let next = self.pending.values().map(|p| p.due).min();
            let message = if let Some(due) = next {
                match rx.recv_timeout(due.saturating_duration_since(Instant::now())) {
                    Ok(m) => m,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            } else {
                let Ok(m) = rx.recv() else {
                    break;
                };
                m
            };
            match message {
                Message::Load(binding) => self.load(&binding),
                Message::Write(binding, body) => self.change(binding, body),
                Message::Finish { erase: true } => {
                    drop(self.db.take());
                    return Database::erase(&self.profile).is_ok();
                }
                Message::Finish { erase: false } => break,
                #[cfg(test)]
                Message::Flush(ack) => {
                    self.due(true);
                    let _ = ack.send(());
                }
            }
        }
        self.due(true);
        true
    }
}
