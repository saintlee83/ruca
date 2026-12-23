//! Reads for a client that keeps rooms on screen.
use super::*;

impl Chats {
    /// The post a request made in this room, without ever making one.
    pub fn group_post_of(
        &self,
        group: Uuid,
        room: Uuid,
        request: Uuid,
    ) -> io::Result<Option<Post>> {
        let (g, room) = (group.to_string(), room.to_string());
        self.db
            .query_row(
                "SELECT seq FROM bot_group_posts WHERE request=? AND g=? AND room=?",
                params![request.to_string(), g, room],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?
            .map(|seq| self.group_post(&g, &room, seq))
            .transpose()
    }

    /// Every named thread of a group, the newest first.
    pub fn group_threads(&self, group: Uuid) -> io::Result<Vec<Room>> {
        let revision = discussion::revision_sql(&self.db)?;
        let mut query = self
            .db
            .prepare(&format!(
                "SELECT id,title,{revision} FROM bot_group_rooms r
                 WHERE g=? AND id!=g ORDER BY created DESC,id"
            ))
            .map_err(db_err)?;
        query
            .query_map([group.to_string()], |r| {
                Ok(Room {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    revision: r.get(2)?,
                })
            })
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)
    }

    /// The rooms of a group where a member still works on an answer.
    pub fn working_group_rooms(&self, group: Uuid) -> io::Result<BTreeSet<String>> {
        let g = group.to_string();
        let active = |column: &str| {
            ids(
                &self.db,
                &format!(
                    "SELECT DISTINCT c.{column} FROM bot_group_chats c JOIN turns t ON t.chat=c.chat
                     WHERE c.g=? AND t.state IN ('queued','running')"
                ),
                &g,
            )
        };
        // A turn whose worker is gone must not leave its room working for ever.
        for chat in active("chat")? {
            self.reconcile(chat.parse().map_err(io::Error::other)?)?;
        }
        Ok(active("room")?.into_iter().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn threads_requests_and_working_rooms_are_read_from_their_own_group() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let chats = Store::at(&root.path().join("profile"))?.chats()?;
        let bot = chats.register_bot(
            root.path(),
            Provider::Claude,
            bots::Role {
                name: "A".into(),
                purpose: "Test room".into(),
                watches: None,
                does: None,
                reports: None,
            },
        )?;
        let group = chats.create_group("Team", &[bot])?;
        let g: Uuid = group.id.parse().unwrap();
        let thread = chats.new_group_room(g, "Side")?;
        let later = chats.new_group_room(g, "Later")?;
        chats
            .db
            .execute(
                "UPDATE bot_group_rooms SET created=created+1 WHERE id=?",
                [later.to_string()],
            )
            .map_err(db_err)?;
        let titles: Vec<_> = chats
            .group_threads(g)?
            .into_iter()
            .map(|room| room.title)
            .collect();
        assert_eq!(titles, ["Later", "Side"]);

        let request = Uuid::new_v4();
        assert!(chats.group_post_of(g, thread, request)?.is_none());
        let post = chats.post_group(
            Message {
                group: g,
                room: Some(thread),
                revision: group.revision,
                request,
                text: "Notes".into(),
                audience: Audience::OwnerNote,
                reply_to: None,
            },
            Path::new(""),
        )?;
        let found = chats.group_post_of(g, thread, request)?.unwrap();
        assert_eq!((found.sequence, found.text), (post.sequence, post.text));
        assert!(chats.group_post_of(g, g, request)?.is_none());

        let member = chats.group_chat(&g.to_string(), &thread.to_string(), &chats.bot(bot)?)?;
        let turn = |created: u64| {
            chats.db.execute(
                "INSERT INTO turns(chat,session,prompt,state,created) VALUES(?,?,'x','running',?)",
                params![member.to_string(), Uuid::new_v4().to_string(), created],
            )
        };
        turn(now() + 60_000).map_err(db_err)?;
        assert_eq!(
            chats.working_group_rooms(g)?,
            BTreeSet::from([thread.to_string()])
        );
        chats
            .db
            .execute("UPDATE turns SET created=1", [])
            .map_err(db_err)?;
        assert!(chats.working_group_rooms(g)?.is_empty());
        Ok(())
    }
}
