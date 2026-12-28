use super::{
    Live, Pane, Role, State, Team,
    args::{Args, BAD, Error},
};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
const REFUSED: Error = "operation is outside the approved team";
const FAILED: Error = "approved tmux operation failed";

fn key_byte(word: &str) -> Option<u8> {
    Some(match word.to_ascii_lowercase().as_str() {
        "enter" | "c-m" | "kpenter" => 13,
        "tab" | "c-i" => 9,
        "space" => 32,
        "backspace" | "bspace" => 127,
        "escape" | "esc" | "c-[" => 27,
        "c-c" => 3,
        "c-d" => 4,
        "c-z" => 26,
        "c-l" => 12,
        _ => return None,
    })
}

fn render(template: &str, index: u32, entry: &Live) -> Result<String, Error> {
    if template.len() > 1024 || template.chars().any(char::is_control) {
        return Err(BAD);
    }
    let mut text = String::new();
    let mut rest = template;
    while let Some((before, after)) = rest.split_once("#{") {
        text.push_str(before);
        let (key, next) = after.split_once('}').ok_or(BAD)?;
        match key {
            "session_name" => text.push_str("ruca"),
            "window_name" => text.push_str("agent-teams"),
            "session_id" => text.push_str("$0"),
            "window_id" => text.push_str("@0"),
            "window_index" => text.push('0'),
            "window_active" => text.push('1'),
            "window_flags" => text.push('*'),
            "pane_id" => text.push_str(&format!("%{index}")),
            "pane_index" => text.push_str(&(index - 1).to_string()),
            "pane_active" => text.push(if entry.active { '1' } else { '0' }),
            "pane_width" => text.push_str(&entry.width.to_string()),
            "pane_height" => text.push_str(&entry.height.to_string()),
            _ => (),
        }
        rest = next;
    }
    text.push_str(rest);
    Ok(text)
}
impl State {
    pub(super) async fn dispatch(
        &mut self,
        team: &Team,
        env: u32,
        argv: &[&str],
        live: &[Live],
    ) -> Result<String, Error> {
        let (op, args) = argv.split_first().ok_or(BAD)?;
        match *op {
            "-V" | "-v" if args.is_empty() => return Ok("tmux 3.4\n".into()),
            "show-options" | "show-option" | "show" => {
                let p = Args::parse(args, "gqsvw", "t")?;
                self.pane(&p, env, true)?;
                if p.words != ["extended-keys"] {
                    return Err(BAD);
                }
                return Ok(if p.flag('v') {
                    "on\n"
                } else {
                    "extended-keys on\n"
                }
                .into());
            }
            // These compatibility messages have no effect on a team-managed terminal. Never
            // forward their values, formats, hook bodies or filenames to the actual tmux server.
            "set-option" | "set" | "set-window-option" | "setw" | "set-hook" | "refresh-client"
            | "attach-session" | "detach-client" | "source-file" | "wait-for" | "resize-pane"
            | "resizep" => return Ok(String::new()),
            "has-session" | "has" => {
                let p = Args::parse(args, "", "t")?;
                self.pane(&p, env, true)?;
                if !p.words.is_empty() {
                    return Err(BAD);
                }
                return Ok(String::new());
            }
            "display-message" | "display" | "displayp" | "list-panes" | "lsp" => {
                let list = matches!(*op, "list-panes" | "lsp");
                let p = Args::parse(args, if list { "" } else { "p" }, "Ft")?;
                let target = self.pane(&p, env, true)?;
                if list && !p.words.is_empty() {
                    return Err(BAD);
                }
                let words = p.words.join(" ");
                let fmt = if !words.is_empty() {
                    words.as_str()
                } else {
                    p.value
                        .get(&'F')
                        .copied()
                        .unwrap_or(if list { "#{pane_id}" } else { "" })
                };
                let mut text = String::new();
                for (&key, pane) in &self.panes {
                    if list || pane.real == target.real {
                        let entry = live.iter().find(|l| l.real == pane.real).ok_or(REFUSED)?;
                        text.push_str(&render(fmt, key, entry)?);
                        text.push('\n');
                    }
                }
                return Ok(text);
            }
            _ => (),
        }
        if !team.write {
            return Err(REFUSED);
        }
        match *op {
            "split-window" | "splitw" | "respawn-pane" | "respawnp" => {
                let split = matches!(*op, "split-window" | "splitw");
                let p = Args::parse(
                    args,
                    if split { "Pbdfhv" } else { "k" },
                    if split { "cFlt" } else { "ct" },
                )?;
                let from = p.target(env, false)?;
                let target = self.panes.get(&from).ok_or(REFUSED)?.clone();
                if p.value
                    .get(&'c')
                    .is_some_and(|s| std::path::Path::new(s) != team.share.path)
                {
                    return Err(REFUSED);
                }
                if p.value.get(&'l').is_some_and(|v| {
                    v.trim_end_matches('%')
                        .parse::<u16>()
                        .map_or(true, |n| n == 0 || n > 4096)
                }) {
                    return Err(BAD);
                }
                if !split && target.role == Role::Leader {
                    return Err(REFUSED);
                }
                if split && self.panes.len() >= 16 {
                    return Err("team pane limit reached");
                }
                if !split && p.words.is_empty() {
                    return Ok(String::new());
                }
                let (role, file) = match p.words.as_slice() {
                    [] | ["cat"] | ["/bin/cat"] => {
                        (Role::Placeholder, std::path::Path::new("/bin/cat"))
                    }
                    ["claude"] | ["claude", "--teammate-mode", "auto"] => {
                        let (bin, id) = team.worker.as_ref().ok_or(REFUSED)?;
                        if !same_file::Handle::from_path(bin).is_ok_and(|h| &h == id) {
                            return Err(REFUSED);
                        }
                        (Role::Worker, bin.as_path())
                    }
                    _ => return Err("the teammate command has not been approved"),
                };
                let cwd = team.share.directory().metadata().map_err(|_| FAILED)?;
                let bin = file.metadata().map_err(|_| FAILED)?;
                let wrapper = ruca_workspace::program::path().map_err(|_| FAILED)?;
                let private = team.share.path.to_str().ok_or(FAILED)?.replace('#', "##");
                let ids = [cwd.dev(), cwd.ino(), bin.dev(), bin.ino()].map(|v| v.to_string());
                let mut cmd = vec![if split {
                    "split-window"
                } else {
                    "respawn-pane"
                }];
                if split {
                    cmd.extend(["-d", "-P", "-F", "#{pane_id}|#{pane_pid}"]);
                    if p.flag('h') {
                        cmd.push("-h")
                    }
                    if p.flag('f') {
                        cmd.push("-f");
                    }
                    if let Some(length) = p.value.get(&'l') {
                        cmd.extend(["-l", length]);
                    }
                    if p.flag('b') {
                        cmd.push("-b")
                    }
                } else {
                    cmd.push("-k")
                }
                cmd.extend([
                    "-t",
                    &target.real,
                    "-c",
                    &private,
                    wrapper.to_str().ok_or(FAILED)?,
                    "--ruca-team-worker",
                ]);
                cmd.extend(ids.iter().map(String::as_str));
                cmd.push(file.to_str().ok_or(FAILED)?);
                if role == Role::Placeholder {
                    cmd.push("-u")
                } else {
                    cmd.extend(["--teammate-mode", "auto"])
                }
                let rows = self.control.call(&cmd).await.map_err(|_| FAILED)?;
                let (key, pane) = if split {
                    let (real, pid) = rows
                        .first()
                        .and_then(|s| s.split_once('|'))
                        .filter(|(r, _)| super::pane_id(r))
                        .ok_or(FAILED)?;
                    let key = self.next;
                    self.next = self.next.checked_add(1).ok_or(FAILED)?;
                    (
                        key,
                        Pane {
                            real: real.into(),
                            pid: pid.parse().map_err(|_| FAILED)?,
                            role,
                        },
                    )
                } else {
                    let rows = self
                        .control
                        .call(&["display-message", "-p", "-t", &target.real, "#{pane_pid}"])
                        .await
                        .map_err(|_| FAILED)?;
                    (
                        from,
                        Pane {
                            real: target.real,
                            pid: rows.first().ok_or(FAILED)?.parse().map_err(|_| FAILED)?,
                            role,
                        },
                    )
                };
                let real = pane.real.clone();
                self.panes.insert(key, pane);
                let after = self.inventory().await.map_err(|_| FAILED)?;
                if split && p.flag('P') {
                    let row = after.iter().find(|v| v.real == real).ok_or(FAILED)?;
                    return Ok(render(
                        p.value.get(&'F').copied().unwrap_or("#{pane_id}"),
                        key,
                        row,
                    )? + "\n");
                }
            }
            "select-pane" | "selectp" | "kill-pane" | "killp" | "last-pane" | "lastp" => {
                let select = matches!(*op, "select-pane" | "selectp");
                let p = Args::parse(args, "", if select { "tPT" } else { "t" })?;
                self.pane(&p, env, false)?;
                if select && (p.value.contains_key(&'P') || p.value.contains_key(&'T')) {
                    return Ok(String::new());
                }
                if !p.words.is_empty() {
                    return Err(BAD);
                }
                let key = if matches!(*op, "lastp" | "last-pane") {
                    self.last.unwrap_or(env)
                } else {
                    p.target(env, false)?
                };
                let pane = self.panes.get(&key).ok_or(REFUSED)?;
                if matches!(*op, "killp" | "kill-pane") {
                    if pane.role == Role::Leader {
                        return Err(REFUSED);
                    }
                    self.control
                        .call(&["kill-pane", "-t", &pane.real])
                        .await
                        .map_err(|_| FAILED)?;
                    self.panes.remove(&key);
                    if self.last == Some(key) {
                        self.last = None
                    }
                } else {
                    self.control
                        .call(&["select-pane", "-t", &pane.real])
                        .await
                        .map_err(|_| FAILED)?;
                    self.last = Some(env);
                }
            }
            "select-layout" => {
                let p = Args::parse(args, "", "t")?;
                let pane = self.pane(&p, env, true)?;
                let [
                    layout @ ("main-vertical" | "main-horizontal" | "even-horizontal"
                    | "even-vertical" | "tiled"),
                ] = p.words.as_slice()
                else {
                    return Err(BAD);
                };
                self.control
                    .call(&["select-layout", "-t", &pane.real, layout])
                    .await
                    .map_err(|_| FAILED)?;
            }
            "send-keys" | "send" => {
                let p = Args::parse(args, "l", "t")?;
                let target = self.pane(&p, env, false)?;
                if target.role != Role::Placeholder {
                    return Err("text input requires a team-created passive pane");
                }
                let mut data = Vec::new();
                if p.flag('l') {
                    data = p.words.join(" ").into_bytes()
                } else {
                    let mut space = false;
                    for word in p.words {
                        if let Some(byte) = key_byte(word) {
                            data.push(byte);
                            space = false;
                        } else {
                            if space {
                                data.push(32);
                            }
                            data.extend_from_slice(word.as_bytes());
                            space = true;
                        }
                    }
                }
                if data.len() > 1024 {
                    return Err(BAD);
                }
                if !data.is_empty() {
                    let hex: Vec<_> = data.iter().map(|b| format!("{b:02x}")).collect();
                    let mut cmd = vec!["send-keys", "-H", "-t", &target.real];
                    cmd.extend(hex.iter().map(String::as_str));
                    self.control.call(&cmd).await.map_err(|_| FAILED)?;
                }
            }
            "capture-pane" | "capturep" => {
                let p = Args::parse(args, "pJN", "tSE")?;
                if ['S', 'E'].iter().any(|k| {
                    p.value
                        .get(k)
                        .is_some_and(|v| *v != "-" && v.parse::<i32>().is_err())
                }) {
                    return Err(BAD);
                }
                let pane = self.pane(&p, env, false)?;
                if pane.role == Role::Leader {
                    return Err("the leader transcript is not shared");
                }
                if !p.words.is_empty() {
                    return Err(BAD);
                }
                if !p.flag('p') {
                    return Ok(String::new());
                }
                let screen = live.iter().find(|p| p.real == pane.real).ok_or(REFUSED)?;
                if u32::from(screen.width) * u32::from(screen.height) > 131_072 {
                    return Err("pane dimensions exceed the capture limit");
                }
                let mut tmp =
                    tempfile::NamedTempFile::new_in(team.private.path()).map_err(|_| FAILED)?;
                let key = format!("ruca-{}", uuid::Uuid::new_v4());
                let path = tmp.path().to_str().ok_or(FAILED)?;
                self.control
                    .call(&["capture-pane", "-t", &pane.real, "-b", &key])
                    .await
                    .map_err(|_| FAILED)?;
                let saved = self.control.call(&["save-buffer", "-b", &key, path]).await;
                self.control
                    .call(&["delete-buffer", "-b", &key])
                    .await
                    .map_err(|_| FAILED)?;
                saved.map_err(|_| FAILED)?;
                let mut content = Vec::new();
                tmp.as_file_mut()
                    .take(65537)
                    .read_to_end(&mut content)
                    .map_err(|_| FAILED)?;
                if content.len() > 65536 {
                    return Err("pane capture exceeds 64 KiB");
                }
                return Ok(String::from_utf8_lossy(&content).into_owned());
            }
            _ => return Err("unsupported team tmux command"),
        }
        Ok(String::new())
    }
    fn pane(&self, args: &Args<'_>, env: u32, window: bool) -> Result<Pane, Error> {
        self.panes
            .get(&args.target(env, window)?)
            .cloned()
            .ok_or(REFUSED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pane_formats_and_key_names_are_rendered_as_data() {
        let pane = Live {
            real: "%530".into(),
            active: true,
            width: 60,
            height: 24,
        };
        assert_eq!(
            render("#{pane_id},#(unused),#{pane_pid}", 7, &pane).unwrap(),
            "%7,#(unused),"
        );
        assert!(render("#{pane_id", 7, &pane).is_err());
        assert!(render("line\n%end 1 2 3", 7, &pane).is_err());
        assert_eq!(key_byte("KPEnter"), Some(13));
        assert_eq!(key_byte("C-D"), Some(4));
        assert_eq!(key_byte("literal"), None);
    }
}
