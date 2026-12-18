//! Keep one original interrupted-turn identity per controlled chat. A remote
//! client sees only an opaque UUID. Never recreate the cut on a retry.
use super::*;
use ruca_sessions::chat::InterruptedTurn;
use std::sync::Mutex;

struct Offer {
    key: Uuid,
    cut: InterruptedTurn,
    startup: bool,
    accepted: Option<u64>,
}
impl Offer {
    fn new(cut: InterruptedTurn, startup: bool) -> Self {
        Self {
            key: Uuid::new_v4(),
            cut,
            startup,
            accepted: None,
        }
    }
    fn row(&self) -> Value {
        json!({"sessionId":self.cut.chat(),"turn":self.cut.number(),"turnItemId":self.key})
    }
}
#[derive(Default)]
pub(super) struct Offers(Mutex<BTreeMap<Uuid, Offer>>);
impl Offers {
    pub(super) fn capture(chats: &Chats, ids: &[Uuid]) -> io::Result<Self> {
        let mut initial = BTreeMap::new();
        for id in ids {
            if let Some(cut) = chats.paired_interruption(*id)? {
                initial.insert(*id, Offer::new(cut, true));
            }
        }
        Ok(Self(Mutex::new(initial)))
    }
    pub(super) fn current(&self, chats: &Chats, id: Uuid) -> io::Result<Value> {
        let Some(cut) = chats.paired_interruption(id)? else {
            return Ok(Value::Null);
        };
        let mut offers = self
            .0
            .lock()
            .map_err(|_| io::Error::other("Missing recovery state"))?;
        let offer = offers
            .entry(id)
            .or_insert_with(|| Offer::new(cut.clone(), false));
        if offer.cut != cut {
            *offer = Offer::new(cut, false);
        }
        Ok(offer.row())
    }
    pub(super) fn apply(
        &self,
        chats: &Chats,
        id: Uuid,
        key: Uuid,
        worker: Option<&Path>,
        startup: bool,
    ) -> io::Result<Value> {
        let mut offers = self
            .0
            .lock()
            .map_err(|_| io::Error::other("Missing recovery state"))?;
        let offer = offers
            .get_mut(&id)
            .filter(|offer| offer.key == key && (!startup || offer.startup))
            .ok_or_else(invalid)?;
        if let Some(turn) = offer.accepted {
            if worker.is_none() {
                return Err(invalid());
            }
            return Ok(json!({"turn":turn,"admitted":true,"replayed":true}));
        }
        let Some(program) = worker else {
            if !startup || chats.paired_interruption(id)?.as_ref() != Some(&offer.cut) {
                return Err(invalid());
            }
            offer.startup = false;
            return Ok(json!({"dismissed":true}));
        };
        let turn = chats
            .continue_interrupted(&offer.cut, program)?
            .ok_or_else(invalid)?;
        offer.accepted = Some(turn);
        Ok(json!({"turn":turn,"admitted":true,"replayed":false}))
    }
}

impl Grants {
    pub(super) fn recovery_list(&self, store: &Store, params: Value) -> Result<Value, Fault> {
        if self.worker.is_none() {
            return Err(DENIED);
        }
        if params != json!({}) {
            return Err(INVALID);
        }
        let chats = self.db.lock(UNAVAILABLE)?;
        let offers = self.offers.0.lock().map_err(|_| UNAVAILABLE)?;
        let mut rows = Vec::new();
        for (id, offer) in offers
            .iter()
            .filter(|(_, offer)| offer.startup && offer.accepted.is_none())
        {
            let info = chats.info(*id).map_err(|_| UNAVAILABLE)?;
            let Some(scope) = self.scopes.iter().find(|g| g.share.session_cwd == info.cwd) else {
                continue;
            };
            let Ok(_hold) = scope.hold_registration(store) else {
                continue;
            };
            if scope.active(store).is_ok()
                && chats
                    .paired_interruption(*id)
                    .map_err(|_| UNAVAILABLE)?
                    .as_ref()
                    == Some(&offer.cut)
            {
                rows.push(offer.row());
            }
        }
        Ok(json!({"sessions":rows}))
    }
}
