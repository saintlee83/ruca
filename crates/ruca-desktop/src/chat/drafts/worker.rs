//! One background writer per enabled window. Each editor keeps its own revision, including two
//! views of the same conversation in a split: one that has nothing new of its own takes over what
//! the other wrote.

use super::{
    Key, Uuid,
    db::{Database, Draft, Error, Snapshot},
};
use eframe::egui::Context;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const QUIET: Duration = Duration::from_millis(250);
/// Until what failed is tried again, as another program can hold the file for a moment.
const RETRY: Duration = Duration::from_secs(2);
/// How often the drafts of open chats are marked as in use.
const RENEW: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Default)]
struct Head {
    version: Option<String>,
    /// What is kept and the editor did not see yet: at first, and once another editor of this
    /// window wrote.
    incoming: Option<Snapshot>,
    loaded: bool,
    error: Option<Error>,
    /// Not all that is attached found room.
    left_out: bool,
    /// How many changes were handed over, and which of them the file has.
    asked: u64,
    done: u64,
}

struct Binding {
    key: Key,
    head: Mutex<Head>,
}

struct Pending {
    binding: Arc<Binding>,
    draft: Option<Draft>,
    /// Where these words were kept until now. They go from there as they are written here.
    from: Vec<Arc<Binding>>,
    asked: u64,
    due: Instant,
}

enum Message {
    Load(Arc<Binding>),
    Write(Pending),
    Forget(Key),
    ForgetBot(Uuid),
    Finish { erase: bool },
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

    pub fn forget(&self, key: Key) {
        if self.tx.send(Message::Forget(key)).is_err() {
            self.status.failed.store(true, Ordering::Release);
        }
    }

    pub fn forget_bot(&self, bot: Uuid) {
        if self.tx.send(Message::ForgetBot(bot)).is_err() {
            self.status.failed.store(true, Ordering::Release);
        }
    }

    /// Whether the last try to read or write failed.
    pub fn failed(&self) -> bool {
        self.status.failed.load(Ordering::Acquire)
    }
    pub fn revoked(&self) -> bool {
        self.status.revoked.load(Ordering::Acquire)
    }

    /// Has all that was handed over written now, and waits for it no longer than this.
    pub fn flush(&self, wait: Duration) -> bool {
        let (ack, done) = mpsc::channel();
        self.tx.send(Message::Flush(ack)).is_ok() && done.recv_timeout(wait).is_ok()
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

    /// Whether it is known what was kept.
    pub fn loaded(&self) -> bool {
        self.binding.head.lock().unwrap().loaded
    }

    /// Whether there is something the editor did not see, and nothing of its own on the way.
    pub fn news(&self) -> bool {
        let head = self.binding.head.lock().unwrap();
        head.incoming.is_some() && head.asked == head.done
    }

    /// Leaves what is kept to the editor that wrote it. It is not replaced then either.
    pub fn pass(&self) {
        let mut head = self.binding.head.lock().unwrap();
        if let Some(Snapshot { version, draft }) = head.incoming.take()
            && draft.is_none()
        {
            head.version = version;
        }
    }

    /// What is kept, once for each time it is new. The editor goes on from there.
    pub fn take(&self) -> Option<Option<Draft>> {
        if self.client.revoked() {
            return None;
        }
        let mut head = self.binding.head.lock().unwrap();
        let Snapshot { version, draft } = head.incoming.take()?;
        head.version = version;
        head.error = None;
        head.left_out = false;
        Some(draft)
    }

    /// The same for a text that several panes read, and only the first may have.
    pub fn take_once(&self) -> Option<Draft> {
        let draft = self.take()??;
        let version = self.binding.head.lock().unwrap().version.clone()?;
        let mut taken = self.client.status.taken.lock().unwrap();
        taken.insert(version).then_some(draft)
    }

    pub fn error(&self) -> Option<Error> {
        self.binding.head.lock().unwrap().error
    }

    /// Whether no room was found for all that is attached.
    pub fn left_out(&self) -> bool {
        self.binding.head.lock().unwrap().left_out
    }

    /// Whether the file has all that was handed over.
    pub fn saved(&self) -> bool {
        let head = self.binding.head.lock().unwrap();
        head.loaded
            && head.error.is_none()
            && !head.left_out
            && head.asked == head.done
            && !self.client.revoked()
    }

    pub fn write(&self, draft: Option<Draft>) {
        self.write_from(draft, vec![]);
    }

    /// The same for words that were kept in other places until now.
    pub fn write_from(&self, draft: Option<Draft>, from: Vec<Self>) {
        if self.client.status.stopped.load(Ordering::Acquire) {
            return;
        }
        let asked = {
            let mut head = self.binding.head.lock().unwrap();
            head.asked += 1;
            head.asked
        };
        let write = Pending {
            binding: self.binding.clone(),
            draft,
            from: from.into_iter().map(|record| record.binding).collect(),
            asked,
            due: Instant::now() + QUIET,
        };
        if self.client.tx.send(Message::Write(write)).is_err() {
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

    /// Before a message is sent whose IDs the store cannot note together: the file then has the
    /// one it goes out by. Not on the UI thread.
    pub fn settle(&self) {
        self.0.client.flush(RETRY);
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
                let mut writer = Writer {
                    ctx,
                    profile,
                    explicit,
                    db: None,
                    pending: HashMap::new(),
                    loads: vec![],
                    editors: vec![],
                    renewed: Instant::now(),
                    status,
                };
                if let Err(error) = writer.db() {
                    writer.failed(error);
                }
                writer.run(rx)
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
    /// The user has just switched it on.
    explicit: bool,
    db: Option<Database>,
    pending: HashMap<Key, Pending>,
    /// What could not be read yet, and when it is tried again.
    loads: Vec<(Arc<Binding>, Instant)>,
    editors: Vec<Weak<Binding>>,
    renewed: Instant,
    status: Arc<Status>,
}

/// Whether the message kept under this ID was sent, and Ruca ended before the draft was gone.
fn sent(profile: &Path, draft: Uuid) -> bool {
    let chats = ruca_sessions::Store::at(profile).and_then(|store| store.chats());
    // Without its answer the words are shown: they are lost more easily than sent twice.
    chats
        .and_then(|chats| chats.draft_sent(draft))
        .unwrap_or(false)
}

impl Writer {
    /// The file, opened again after a failure.
    fn db(&mut self) -> Result<&mut Database, Error> {
        if self.db.is_none() {
            self.db = Some(Database::start(&self.profile, self.explicit)?);
            self.explicit = false;
        }
        Ok(self.db.as_mut().unwrap())
    }

    fn failed(&mut self, err: Error) {
        let known = match err {
            Error::Disabled => self.status.revoked.swap(true, Ordering::AcqRel),
            // A failed removal is still relevant when its editor has closed.
            Error::Unavailable => {
                self.db = None;
                self.status.failed.swap(true, Ordering::AcqRel)
            }
            Error::Changed | Error::Full => true,
        };
        if !known {
            self.ctx.request_repaint();
        }
    }

    /// The same for one editor. Another try that fails as the last one did draws nothing.
    fn failed_for(&mut self, binding: &Binding, err: Error) {
        let before = binding.head.lock().unwrap().error.replace(err);
        if before != Some(err) {
            self.ctx.request_repaint();
        }
        self.failed(err);
    }

    /// Marks the drafts of the open chats as in use.
    fn renew(&mut self) {
        let open = self.editors.iter().filter_map(Weak::upgrade);
        let open: Vec<_> = open.map(|editor| editor.key).collect();
        if let Some(db) = &mut self.db {
            // Tried again the next time.
            let _ = db.stays(open);
        }
        self.renewed = Instant::now();
    }

    fn read(&mut self, key: Key) -> Result<Snapshot, Error> {
        let found = self.db()?.read(key)?;
        let Some(draft) = &found.draft else {
            return Ok(found);
        };
        if !sent(&self.profile, draft.id) {
            return Ok(found);
        }
        // Tried again the next time it is read.
        let _ = self.db()?.change(key, found.version.as_deref(), None);
        Ok(Snapshot {
            draft: None,
            ..found
        })
    }

    fn load(&mut self, binding: Arc<Binding>) {
        self.flush(binding.key);
        for pending in self.pending.values_mut() {
            // Words that could not leave this place yet are shown here again.
            pending.from.retain(|from| from.key != binding.key);
        }
        match self.read(binding.key) {
            Ok(snapshot) => {
                let mut head = binding.head.lock().unwrap();
                head.incoming = Some(snapshot);
                head.loaded = true;
                head.error = None;
                drop(head);
                self.editors.retain(|editor| editor.strong_count() > 0);
                self.editors.push(Arc::downgrade(&binding));
                self.status.failed.store(false, Ordering::Release);
                self.ctx.request_repaint();
            }
            Err(err) => {
                self.failed_for(&binding, err);
                if err == Error::Unavailable {
                    self.loads.push((binding, Instant::now() + RETRY));
                }
            }
        }
    }

    fn write(&mut self, pending: Pending) {
        let Pending {
            binding,
            draft,
            from,
            asked,
            ..
        } = pending;
        let key = binding.key;
        let version = |binding: &Binding| binding.head.lock().unwrap().version.clone();
        let (expected, places) = (version(&binding), from.iter());
        let places: Vec<_> = places.map(|from| (from.key, version(from))).collect();
        let saved = self
            .db()
            .and_then(|db| db.change_from(key, expected.as_deref(), draft.as_ref(), &places));
        match saved {
            Ok(saved) => {
                let mut head = binding.head.lock().unwrap();
                if head.error.is_some() || head.left_out != saved.left_out {
                    self.ctx.request_repaint();
                }
                head.version = saved.version;
                head.incoming = None;
                head.left_out = saved.left_out;
                head.error = None;
                head.done = asked;
                drop(head);
                self.status.failed.store(false, Ordering::Release);
                for binding in from.iter().chain([&binding]) {
                    self.tell(binding);
                }
                if self.renewed.elapsed() > RENEW {
                    self.renew();
                }
            }
            Err(err) => {
                self.failed_for(&binding, err);
                if matches!(err, Error::Unavailable | Error::Full) {
                    let due = Instant::now() + RETRY;
                    let again = Pending {
                        binding,
                        draft,
                        from,
                        asked,
                        due,
                    };
                    self.pending.insert(key, again);
                }
            }
        }
    }

    /// Tells the other editors of the same draft what `binding` wrote.
    fn tell(&mut self, binding: &Arc<Binding>) {
        let same = |editor: &Weak<Binding>| {
            let editor = editor.upgrade()?;
            (editor.key == binding.key && !Arc::ptr_eq(&editor, binding)).then_some(editor)
        };
        let others: Vec<_> = self.editors.iter().filter_map(same).collect();
        if others.is_empty() {
            return;
        }
        if let Ok(snapshot) = self.db().and_then(|db| db.read(binding.key)) {
            for editor in others {
                editor.head.lock().unwrap().incoming = Some(snapshot.clone());
            }
            self.ctx.request_repaint();
        }
    }

    fn flush(&mut self, key: Key) {
        if let Some(pending) = self.pending.remove(&key) {
            self.write(pending);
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
        for (binding, due) in std::mem::take(&mut self.loads) {
            if Arc::strong_count(&binding) == 1 {
                // Its editor is gone.
            } else if due <= now {
                self.load(binding);
            } else {
                self.loads.push((binding, due));
            }
        }
    }

    fn change(&mut self, mut change: Pending) {
        let key = change.binding.key;
        if self
            .pending
            .get(&key)
            .is_some_and(|p| !Arc::ptr_eq(&p.binding, &change.binding))
        {
            self.flush(key);
        }
        if let Some(before) = self.pending.remove(&key)
            && Arc::ptr_eq(&before.binding, &change.binding)
        {
            // It could not be written yet, so its words are still there.
            change.from.extend(before.from);
        }
        for from in &change.from {
            // What was typed there last is part of what is written now.
            let same = |p: &Pending| Arc::ptr_eq(&p.binding, from);
            if self.pending.get(&from.key).is_some_and(same) {
                self.pending.remove(&from.key);
            }
        }
        let now = change.draft.is_none() || !change.from.is_empty();
        if change.draft.is_none() {
            // Not before the same words are kept elsewhere, if they moved.
            self.due(true);
        }
        self.pending.insert(key, change);
        if now {
            self.flush(key);
        }
    }

    fn run(mut self, rx: Receiver<Message>) -> bool {
        loop {
            self.due(false);
            let loads = self.loads.iter().map(|(_, due)| *due);
            let next = self.pending.values().map(|p| p.due).chain(loads).min();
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
                Message::Load(binding) => self.load(binding),
                Message::Write(change) => self.change(change),
                Message::Forget(key) => {
                    self.pending.remove(&key);
                    if let Err(err) = self.db().and_then(|db| db.forget(key)) {
                        self.failed(err);
                    }
                }
                Message::ForgetBot(bot) => {
                    self.due(true);
                    if let Err(err) = self.db().and_then(|db| db.forget_bot(bot)) {
                        self.failed(err);
                    }
                }
                Message::Finish { erase: true } => {
                    drop(self.db.take());
                    return Database::erase(&self.profile).is_ok();
                }
                Message::Finish { erase: false } => break,
                Message::Flush(ack) => {
                    self.due(true);
                    let _ = ack.send(());
                }
            }
        }
        self.due(true);
        self.renew();
        true
    }
}
