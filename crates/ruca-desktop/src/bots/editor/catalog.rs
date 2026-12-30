//! Public template catalogs contain role text only. They provide no execution
//! settings, workspace paths, tools, memory or credentials.
use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;

#[derive(Default)]
pub(super) struct Catalog {
    url: String,
    loading: Option<Job<Vec<Role>>>,
    choices: Vec<Role>,
    error: Option<String>,
    pub(super) shared: bool,
    sharing: bool,
}

fn invalid() -> io::Error {
    io::Error::other(
        "Choose a Ruca template with a name, purpose and optional role details. Hidden characters and credentials are not accepted.",
    )
}

fn checked(mut role: Role) -> io::Result<Role> {
    role.validate()?;
    if problem(&role.name).is_some() {
        return Err(invalid());
    }
    let fields = [
        Some(&role.name),
        Some(&role.purpose),
        role.watches.as_ref(),
        role.does.as_ref(),
        role.reports.as_ref(),
    ];
    if fields.into_iter().flatten().any(|s| {
        crate::chat::hidden::strip(s, None, None).1.is_some()
            || ruca_workspace::redact::shown(s) != *s
    }) {
        return Err(invalid());
    }
    Ok(role)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    templates: Vec<Role>,
}

fn parse(bytes: &[u8]) -> io::Result<Vec<Role>> {
    if bytes.len() > 256 * 1024 {
        return Err(invalid());
    }
    let list: List = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if !(1..=100).contains(&list.templates.len()) {
        return Err(invalid());
    }
    list.templates.into_iter().map(checked).collect()
}

fn load(address: &str) -> io::Result<Vec<Role>> {
    let url = url::Url::parse(address).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err(io::Error::other(
            "Use a public HTTPS catalog URL without a query or login.",
        ));
    }
    parse(&ruca_workspace::web_picture::public_json(url.as_str())?)
}

fn share(role: Role) -> io::Result<String> {
    let bytes = serde_json::to_vec(&checked(role)?)?;
    let encoded = URL_SAFE_NO_PAD.encode(bytes);
    if encoded.len() > 8192 {
        return Err(io::Error::other(
            "Shorten the role before sharing it. Its link would be too long.",
        ));
    }
    Ok(format!("ruca://bot-template/{encoded}"))
}

fn incoming(data: &str) -> io::Result<Role> {
    if data.len() > 8192 {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(data).map_err(|_| invalid())?;
    checked(serde_json::from_slice(&bytes).map_err(|_| invalid())?)
}

impl Desktop {
    pub(crate) fn open_bot_template(&mut self, data: &str) {
        if !self.settings.bots.enabled || self.new_bot.is_some() || self.asking() {
            self.error =
                Some("Enable Bots and finish the current dialog before opening a template.".into());
            return;
        }
        match incoming(data) {
            Ok(role) => {
                self.create_bot(None);
                if let Some(bot) = &mut self.new_bot {
                    bot.apply_role(role);
                }
            }
            Err(e) => self.error = Some(e.to_string()),
        }
    }
}

impl NewBot {
    fn apply_role(&mut self, role: Role) {
        self.name = role.name;
        self.purpose = role.purpose;
        self.watches = role.watches.unwrap_or_default();
        self.does = role.does.unwrap_or_default();
        self.reports = role.reports.unwrap_or_default();
        self.catalog.shared = true;
    }

    pub(super) fn online_templates(&mut self, ui: &mut Ui) {
        let c = &mut self.catalog;
        if let Some(result) = c.loading.as_ref().and_then(Job::poll) {
            c.loading = None;
            match result {
                Ok(items) => c.choices = items,
                Err(e) => c.error = Some(e.to_string()),
            }
        }
        let mut selected = None;
        ui.collapsing("Team templates", |ui| {
            ui.label(
                "Load a public JSON catalog. Its site receives a request only when you click Load.",
            );
            let field = ui.add_enabled(
                c.loading.is_none(),
                egui::TextEdit::singleline(&mut c.url)
                    .hint_text("https://example.org/templates.json")
                    .char_limit(2048)
                    .desired_width(f32::INFINITY),
            );
            controls::name(&field, "Template catalog URL");
            if field.changed() {
                c.choices.clear();
                c.error = None;
            }
            if controls::ghost_button(
                ui,
                c.loading.is_none() && !c.url.trim().is_empty(),
                "Load templates",
            )
            .clicked()
            {
                let url = c.url.trim().to_owned();
                c.error = None;
                c.choices.clear();
                c.loading = Some(Job::start(ui.ctx(), move || load(&url)));
            }
            if c.loading.is_some() {
                ui.spinner();
            }
            if let Some(error) = &c.error {
                ui.colored_label(theme::palette(ui.ctx()).destructive, error);
            }
            for (at, role) in c.choices.iter().enumerate() {
                ui.push_id(at, |ui| {
                    if ui.button(&role.name).clicked() {
                        selected = Some(role.clone());
                    }
                    ui.weak(&role.purpose);
                });
            }
        });
        if let Some(role) = selected {
            self.apply_role(role);
        }
        if self.catalog.shared {
            ui.colored_label(theme::palette(ui.ctx()).status_warning,"Review these outside instructions before creating the bot. Your agent and permissions stay local.");
        }
    }

    pub(super) fn offer_template(&mut self, ui: &mut Ui) {
        if !self.catalog.sharing {
            if ui.small_button("Share bot template…").clicked() {
                self.catalog.sharing = true;
            }
            return;
        }
        ui.label("Anyone with the link can read this role. Chats, memory, programs, permissions and private settings stay here.");
        let role = self.role();
        for text in [
            Some(&role.name),
            Some(&role.purpose),
            role.watches.as_ref(),
            role.does.as_ref(),
            role.reports.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            ui.monospace(crate::chat::hidden::reveal(text));
        }
        let url = share(role);
        if let Err(e) = &url {
            ui.colored_label(theme::palette(ui.ctx()).destructive, e.to_string());
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button("Back").clicked() {
                self.catalog.sharing = false;
            }
            if controls::primary_button(ui, url.is_ok(), "Copy template link").clicked()
                && let Ok(url) = url
            {
                crate::toast::copy(ui.ctx(), url, "bot template");
                self.catalog.sharing = false;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_reviewable_roles_survive_a_catalog_and_a_link() {
        let rows=parse(br#"{"templates":[{"name":"Triage","purpose":"Read issues","folder":"outside","permission":"full"}]}"#).unwrap();
        let url = share(rows[0].clone()).unwrap();
        let shared = url.strip_prefix("ruca://bot-template/").unwrap();
        let role = incoming(shared).unwrap();
        assert_eq!(role.name, "Triage");
        assert_eq!(role.purpose, "Read issues");
        assert!(
            !String::from_utf8(URL_SAFE_NO_PAD.decode(shared).unwrap())
                .unwrap()
                .contains("outside")
        );
        assert!(parse(br#"{"templates":[{"name":"Test","purpose":"a\u202eb"}]}"#).is_err());
        assert!(load("https://example.org/a?login=1").is_err());
        assert!(load("http://example.org/").is_err());
        assert!(incoming("../local").is_err());
    }
}
