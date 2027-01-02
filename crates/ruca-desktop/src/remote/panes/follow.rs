//! The stream owns its runtime and a single replaceable screen. Dropping the
//! last receiver closes the transport, including while connecting or idle.
use super::*;
use ruca_remote::terminal_follow::{Route, recover_screen};
use std::path::PathBuf;

const RECHECK: Duration = Duration::from_secs(25);

struct Follow {
    row: Terminal,
    runtime: String,
    offer: Offer,
    ssh: String,
    path: PathBuf,
    ctx: egui::Context,
}

pub(super) async fn open(
    row: Terminal,
    runtime: String,
    offer: Offer,
    ssh: &str,
    path: &Path,
    ctx: &egui::Context,
) -> Result<watch::Receiver<Update>> {
    let follow = Follow {
        row,
        runtime,
        offer,
        ssh: ssh.to_owned(),
        path: path.to_owned(),
        ctx: ctx.clone(),
    };
    let (tx, mut rx) = watch::channel(None);
    std::thread::Builder::new()
        .name("remote-pane".into())
        .spawn(move || {
            let run = || -> Result<()> {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| UNAVAILABLE)?;
                rt.block_on(async {
                    tokio::select! {
                        biased;
                        _=tx.closed()=>Ok(()),
                        result=follow.observe(&tx)=>result,
                    }
                })
            };
            if let Err(why) = run() {
                follow.send(&tx, Err(why));
            }
        })
        .map_err(|_| UNAVAILABLE)?;
    tokio::time::timeout(EXPIRE, rx.changed())
        .await
        .map_err(|_| EXPIRED)?
        .map_err(|_| UNAVAILABLE)?;
    {
        let first = rx.borrow();
        let frame = first
            .as_ref()
            .ok_or(UNAVAILABLE)?
            .as_ref()
            .map_err(|e| *e)?;
        frame.checked.remaining()?;
    }
    Ok(rx)
}

impl Follow {
    fn same_link(&self) -> Result<()> {
        if Offer::read_file(&self.path)
            .is_ok_and(|offer| screen_binding(&offer) == self.row.binding)
        {
            Ok(())
        } else {
            Err(CHANGED)
        }
    }

    fn send(&self, tx: &watch::Sender<Update>, state: Result<Frame>) {
        tx.send_replace(Some(state));
        self.ctx.request_repaint();
    }

    async fn observe(&self, tx: &watch::Sender<Update>) -> Result<()> {
        self.same_link()?;
        tokio::select! {
            result = self.stream(tx) => result?,
            check = self.monitor(tx, false) => return check,
        }
        // The initial receipt may have described a live PTY. Resolve its
        // final state after the last data, including an owner lost mid-read.
        let mut frame = tx.borrow().clone().transpose()?.ok_or(UNAVAILABLE)?;
        if frame.status.state == State::Running && frame.phase != Phase::Waiting {
            frame.phase = Phase::Finalizing;
            self.send(tx, Ok(frame));
        }
        self.verify(tx, true).await?;
        self.monitor(tx, true).await
    }

    async fn stream(&self, tx: &watch::Sender<Update>) -> Result<()> {
        let started = Checked::now();
        let route = if self.ssh.is_empty() {
            Route::Direct
        } else {
            Route::Ssh(&self.ssh)
        };
        let mut status = None;
        let mut screen = wire::Screen::default();
        let mut seen = false;
        let mut ended = false;
        let mut unsupported = false;
        let mut accept = |event: Value| -> Result<()> {
            match event["type"].as_str() {
                Some("pane") if status.is_none() => {
                    status = Some(wire::observe(&event, &self.row)?);
                }
                Some("end") if seen => ended = true,
                Some("scrollback" | "data") => {
                    let original = status.ok_or(CHANGED)?;
                    if !seen && event["type"] == "scrollback" && event.get("nextOffset").is_none() {
                        unsupported = true;
                        return Err(CHANGED);
                    }
                    let previous = tx.borrow().clone().transpose()?;
                    let (text, clipped, position) = screen.update(&event)?;
                    if !seen {
                        self.same_link()?;
                    }
                    let (status, checked) =
                        previous.map_or((original, started), |frame| (frame.status, frame.checked));
                    checked.remaining()?;
                    self.send(
                        tx,
                        Ok(Frame {
                            status,
                            checked,
                            text,
                            clipped,
                            phase: status.delivery(position)?,
                            position,
                        }),
                    );
                    seen = true;
                }
                _ => return Err(CHANGED),
            }
            Ok(())
        };
        let result = recover_screen(
            self.offer.clone(),
            route,
            &self.row.worktree_id,
            self.row.id,
            &self.runtime,
            |event| {
                accept(event).map_err(std::io::Error::other)?;
                Ok(())
            },
        )
        .await;
        if unsupported {
            return Err("Update the host to follow terminal screen changes.");
        }
        result.map_err(|_| if seen { UNAVAILABLE } else { DENIED })?;
        if !ended {
            return Err(UNAVAILABLE);
        }
        Ok(())
    }

    // A quiet socket produces no data. Also recheck a retained screen while
    // it is visible. The original link, runtime, worker and byte range must agree.
    async fn monitor(&self, tx: &watch::Sender<Update>, ended: bool) -> Result<()> {
        loop {
            tokio::time::sleep(RECHECK).await;
            if tx.borrow().is_some() {
                self.verify(tx, ended).await?;
            }
        }
    }

    async fn verify(&self, tx: &watch::Sender<Update>, ended: bool) -> Result<()> {
        self.same_link()?;
        let checked = Checked::now();
        let request = RuntimeRequest::TerminalRecoverPane {
            worktree_id: self.row.worktree_id.clone(),
            terminal: self.row.id,
        };
        let response = query(self.offer.clone(), &self.ssh, request).await?;
        let now = wire::observe(wire::result(&response, &self.runtime)?, &self.row)?;
        self.same_link()?;
        // Use the newest screen: the stream can progress while awaiting
        // this reply. A late check must never restore a previous display.
        let last = tx.borrow().clone().transpose()?.ok_or(UNAVAILABLE)?;
        self.send(tx, Ok(last.confirm(now, checked, ended)?));
        Ok(())
    }
}

impl Observation {
    pub(super) fn delivery(self, position: u64) -> Result<Phase> {
        if position < self.end {
            return Ok(Phase::Waiting);
        }
        if self.state == State::Running {
            // Output can arrive while an independent access probe is in flight.
            return Ok(Phase::Current);
        }
        if position != self.end {
            return Err(CHANGED);
        }
        // Confirm the stream ended at exactly this position before presenting
        // the saved history, even for a terminal that had already exited.
        Ok(Phase::Finalizing)
    }
}

impl Frame {
    pub(super) fn confirm(
        mut self,
        now: Observation,
        checked: Checked,
        ended: bool,
    ) -> Result<Self> {
        self.checked.remaining()?;
        if !self.status.accepts(now) || ended && now.state == State::Running {
            return Err(CHANGED);
        }
        // A permission check provides a target, never proof of delivery.
        // A partial chunk, resize or another successful probe cannot erase
        // the previous target before the stream actually reaches it.
        if self.position < self.status.end || ended && self.position < now.end {
            return Err(STALLED);
        }
        let phase = now.delivery(self.position)?;
        self.phase = if ended { Phase::Current } else { phase };
        self.status = now;
        if ended || now.state == State::Running {
            self.checked = checked;
        }
        Ok(self)
    }
}
