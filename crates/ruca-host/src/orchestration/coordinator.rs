//! A coordinator starts only the reviewed plan. Dropping the client socket
//! does not cancel it. A restarted host needs the same explicit approval
//! and coordinate call. The run database deduplicates worker reservations.
use super::{
    BTreeMap, Chats, Command, DENIED, Fault, Grants, INVALID, Scope, UNAVAILABLE, Uuid, Value,
    ensure, failure, json,
};
use crate::Host;
use ruca_sessions::chat::runs::coordinator::{Progress, Ticket};
use std::{
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

pub(super) struct Approval {
    index: usize,
    ticket: Ticket,
    transition: Mutex<()>,
    driving: Arc<AtomicBool>,
}

impl Approval {
    pub(super) fn driving(&self, status: &ruca_sessions::chat::runs::coordinator::Status) -> bool {
        status.driven_by(&self.ticket) && self.driving.load(Ordering::Acquire)
    }
}

impl Grants {
    pub(crate) fn active_coordinators(&self) -> usize {
        self.coordinators
            .values()
            .filter(|approval| approval.driving.load(Ordering::Acquire))
            .count()
    }
}

pub(super) fn open(
    scopes: &[Scope],
    chats: &Chats,
    specs: &[String],
) -> anyhow::Result<BTreeMap<Uuid, Approval>> {
    ensure!(
        specs.len().is_multiple_of(3) && specs.len() <= 48,
        "Approve up to 16 complete run plans"
    );
    let mut approved = BTreeMap::new();
    for parts in specs.chunks_exact(3) {
        let run = parts[0].parse::<Uuid>()?;
        let max = parts[2].parse::<u8>()?;
        let mut found = None;
        for (index, scope) in scopes.iter().enumerate() {
            let runs = chats.runs(&scope.grant.share.session_cwd)?;
            if runs.show(run).is_err() {
                continue;
            }
            let review = runs.review_coordinator(run, max)?;
            ensure!(
                review.version == parts[1],
                "This plan changed. Review the run before granting it again"
            );
            found = Some(Approval {
                index,
                ticket: Ticket::new(run, &review.version, max, 250)?,
                transition: Mutex::new(()),
                driving: Arc::new(AtomicBool::new(false)),
            });
            break;
        }
        let grant = found.ok_or_else(|| {
            anyhow::anyhow!("Share the selected run's workspace before approving coordination")
        })?;
        ensure!(
            approved.insert(run, grant).is_none(),
            "Approve a run only once"
        );
    }
    Ok(approved)
}

struct Driver(Arc<AtomicBool>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn tick(host: &Host, grants: &Grants, ticket: &Ticket) -> Result<Progress, Fault> {
    let approval = grants.coordinators.get(&ticket.id()).ok_or(DENIED)?;
    let grant = &grants.scopes[approval.index].grant;
    let chats = grants.store.lock(UNAVAILABLE)?;
    let _hold = grant.hold_registration(&host.store).map_err(|_| DENIED)?;
    grant.active(&host.store)?;
    let worker = grants.worker.as_ref().ok_or(DENIED)?.check()?;
    let runs = chats.runs(&grant.share.session_cwd).map_err(failure)?;
    runs.advance_coordinator(ticket, worker).map_err(failure)
}

fn pause(grants: &Grants, ticket: &Ticket) {
    if grants
        .store
        .lock(UNAVAILABLE)
        .ok()
        .is_none_or(|chats| chats.pause_coordinator_ticket(ticket).is_err())
    {
        eprintln!(
            "Unable to record a coordinator pause. Check the approved database before resuming."
        );
    }
}

fn drive(host: Weak<Host>, ticket: Ticket, driver: Driver) {
    loop {
        let progress = {
            let Some(host) = host.upgrade() else { return };
            let Some(grants) = host.runs.as_ref() else {
                return;
            };
            let Some(approval) = grants.coordinators.get(&ticket.id()) else {
                return;
            };
            // Serialize start and exit, including the interval between
            // persisting a pause and releasing the in-process driver.
            let Ok(_transition) = approval.transition.lock() else {
                return;
            };
            match tick(&host, grants, &ticket) {
                Ok(Progress::Finished) => {
                    drop(driver);
                    return;
                }
                Ok(value) => value,
                Err(_) => {
                    pause(grants, &ticket);
                    drop(driver);
                    return;
                }
            }
        };
        if progress == Progress::Waiting {
            thread::sleep(ticket.interval());
        }
    }
}

pub(crate) fn coordinate(host: &Arc<Host>, mut params: Value) -> Result<Value, Fault> {
    let grants = host.runs.as_ref().ok_or(DENIED)?;
    let selector = params
        .as_object_mut()
        .and_then(|obj| obj.remove("worktree"))
        .ok_or(INVALID)?;
    let Command::Coordinate {
        run,
        spec,
        max_concurrent,
        poll_interval_ms,
    } = serde_json::from_value(json!({"orchestration.run":params})).map_err(|_| INVALID)?
    else {
        return Err(INVALID);
    };
    let approval = grants.coordinators.get(&run).ok_or(DENIED)?;
    let scope = &grants.scopes[approval.index];
    if !scope.grant.share.matches(selector.as_str().ok_or(INVALID)?)
        || max_concurrent != approval.ticket.max_concurrent()
    {
        return Err(DENIED);
    }
    let ticket = approval
        .ticket
        .with_interval(poll_interval_ms)
        .map_err(|_| INVALID)?;
    let _transition = approval.transition.lock().map_err(|_| UNAVAILABLE)?;
    let receipt = {
        let chats = grants.store.lock(UNAVAILABLE)?;
        let _hold = scope
            .grant
            .hold_registration(&host.store)
            .map_err(|_| DENIED)?;
        scope.grant.active(&host.store)?;
        grants.worker.as_ref().ok_or(DENIED)?.check()?;
        chats
            .runs(&scope.grant.share.session_cwd)
            .map_err(failure)?
            .begin_coordinator(&ticket, &spec)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::WouldBlock => {
                    ("coordinator_busy", "Stop or resume the existing run first")
                }
                _ => failure(e),
            })?
    };
    if receipt["status"] == "running" && !approval.driving.swap(true, Ordering::AcqRel) {
        let driver = Driver(Arc::clone(&approval.driving));
        let weak = Arc::downgrade(host);
        let active = ticket.clone();
        if thread::Builder::new()
            .name("run-coordinator".into())
            .spawn(move || drive(weak, active, driver))
            .is_err()
        {
            pause(grants, &ticket);
            return Err(UNAVAILABLE);
        }
    }
    Ok(receipt)
}
