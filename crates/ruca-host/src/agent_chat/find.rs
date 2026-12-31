//! A read-only Find shares exactly the selected native chat, never a
//! workspace, provider home, approval-only chat or imported archive.
use super::*;
use ruca_sessions::chat::find::Request;
pub(super) use ruca_sessions::chat::find::Target;

impl Grants {
    pub(super) fn native_target(&self, id: Uuid) -> io::Result<&Target> {
        self.searches
            .get(&id)
            .or_else(|| {
                self.slots
                    .values()
                    .find(|slot| slot.opened.get() == Some(&id))
                    .and_then(|slot| slot.search.get()?.as_ref())
            })
            .ok_or_else(|| io::ErrorKind::PermissionDenied.into())
    }

    pub(super) fn find(&self, chats: &Chats, id: Uuid, cmd: Command) -> io::Result<Value> {
        let Find {
            query,
            range,
            anchor,
            index,
            first_only,
            fold_search_variants,
            before,
            limit,
        } = cmd
        else {
            return Err(invalid());
        };
        self.native_target(id)?.find(
            chats,
            &Request {
                query,
                range: range.map(|r| r.from..=r.to),
                anchor,
                index,
                first_only,
                fold_search_variants,
                before,
                limit,
            },
        )
    }
}
