//! Card rows follow the open tab strip. Activity owns status and read state,
//! including a legacy Chat tab that is showing a selected conversation.
use super::{AgentLine, Desktop, Path, Tab, ThreadKey, egui};

impl Desktop {
    pub(super) fn card_agents(&self, workspace: &Path) -> Vec<AgentLine> {
        let list = self.benches.get(workspace).map(|tabs| &tabs.list);
        let ttl = std::time::Duration::from_millis(self.settings.cache_ttl_ms);
        let mut rows = Vec::new();
        for (tab, entry) in list.into_iter().flatten().enumerate() {
            let Tab::Terminal(split) = entry else {
                continue;
            };
            for pane in split.leaves().into_iter().filter(|pane| !pane.ended) {
                let Some(agent) = pane.running_agent() else {
                    continue;
                };
                let cache_left = pane
                    .idle_since
                    .filter(|_| self.settings.cache_timer && agent == "claude")
                    .map(|at| ttl.saturating_sub(at.elapsed()))
                    .filter(|left| !left.is_zero());
                rows.push((
                    tab,
                    AgentLine {
                        agent,
                        label: pane.label().to_owned(),
                        status: crate::activity::status(pane),
                        unread: self.inbox.unread(pane),
                        key: ThreadKey::Terminal(pane.id()),
                        markable: true,
                        terminal: None,
                        cache_left,
                    },
                ));
            }
        }
        rows.extend(
            self.native_threads(Some(workspace))
                .map(|(chat, has_turn)| {
                    (
                        chat.tab,
                        AgentLine {
                            agent: chat.agent,
                            label: chat.title,
                            status: chat.status,
                            unread: chat.unread,
                            key: chat.key,
                            markable: has_turn,
                            terminal: match chat.key {
                                ThreadKey::Chat(id) => self.native_terminal(workspace, id),
                                ThreadKey::Terminal(_) => None,
                            },
                            cache_left: None,
                        },
                    )
                }),
        );
        rows.extend(self.unopened_in(workspace).filter_map(|row| {
            let (label, status, unread) = self.unopened_words(row);
            let line = AgentLine {
                agent: row.agent?,
                label,
                status,
                unread,
                key: row.key,
                markable: true,
                terminal: None,
                cache_left: None,
            };
            Some((usize::MAX, line))
        }));
        // Stable sorting keeps the pane order of each split terminal tab.
        rows.sort_by_key(|(tab, _)| *tab);
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// The agents of the card: which conversation, whose, and what it is doing.
    pub(crate) fn open_agents(
        &self,
        workspace: &Path,
    ) -> impl Iterator<Item = (ThreadKey, &'static str, &'static str)> + use<> {
        let agents = self.card_agents(workspace).into_iter();
        agents.map(|line| (line.key, line.agent, line.status))
    }

    pub(super) fn copy_agent_reference(
        &self,
        ctx: &egui::Context,
        workspace: &Path,
        key: ThreadKey,
    ) {
        let list = self.benches.get(workspace).map(|tabs| &tabs.list);
        let closed;
        let (tab, conversation) = match key {
            ThreadKey::Terminal(pane) => (
                list.into_iter().flatten().find(|tab| tab.has_session(pane)),
                None,
            ),
            ThreadKey::Chat(id) => {
                closed = Tab::Conversation(id, String::new());
                let open = self.chat_index(workspace, id);
                let open = open.and_then(|at| list?.get(at));
                (open.or(Some(&closed)), Some(id))
            }
        };
        if let Some(tab) = tab {
            crate::toast::copy(
                ctx,
                crate::workbench::tab_reference(tab, workspace, conversation),
                "tab ID",
            );
        }
    }
}
