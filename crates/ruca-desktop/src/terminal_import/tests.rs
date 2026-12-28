use super::*;
use eframe::egui::accesskit::Role;
use egui_kittest::{Harness, kittest::Queryable};
use std::{collections::HashMap, ffi::OsString, fs, path::PathBuf, time::Duration};

/// A home folder of its own, with variables of its own.
struct Computer {
    dir: tempfile::TempDir,
    variables: HashMap<&'static str, OsString>,
}

impl Computer {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        // Ghostty's own themes are looked for here and not on the computer of the tests.
        let resources = dir.path().join("resources").into_os_string();
        let variables = HashMap::from([("GHOSTTY_RESOURCES_DIR", resources)]);
        Self { dir, variables }
    }

    fn path(&self, file: &str) -> PathBuf {
        self.dir.path().join(file)
    }

    fn write(&self, file: &str, text: impl AsRef<[u8]>) {
        let path = self.path(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(&self, source: Source) -> io::Result<Import> {
        let places = Places {
            home: self.dir.path().to_owned(),
            variable: &|name| self.variables.get(name).cloned(),
            mac: true,
        };
        read(source, &places)
    }

    /// Ruca's settings after an import, and what was left out.
    fn applied(&self, source: Source) -> (Settings, Vec<String>) {
        let import = self.read(source).unwrap();
        let mut settings = Settings::default();
        for change in &import.changes {
            (change.set)(&mut settings);
        }
        (settings, import.left_out)
    }
}

fn palette(settings: &Settings, name: &str) -> Palette {
    crate::terminal_themes::find(name, &settings.custom_terminal_themes).unwrap()
}

const GHOSTTY: &str = ".config/ghostty/config";
const KITTY_CONF: &str = ".config/kitty/kitty.conf";

#[test]
fn ghostty_brings_its_theme_font_cursor_and_padding() {
    let mut computer = Computer::new();
    computer.write(
        GHOSTTY,
        "# theme = Not This\n\
         theme = My Theme\n\
         font-family = Old Font\n\
         font-family = \"\"\n\
         font-family = \"Code Font\"\n\
         font-family = Second Font\n\
         font-size = 40\n\
         font-size = 15.5\n\
         palette = 2=#00ff00\n\
         palette = 200=#123456\n\
         cursor-color = #abc\n\
         command = /bin/sh -c 'touch ran'\n\
         env = TOKEN=not-shown\n\
         keybind = super+t=new_tab\n\
         config-file = more/colors\n\
         config-file = ?missing\n\
         config-file = \"gone\"\n\
         an odd line with a secret\n",
    );
    computer.write(
        ".config/ghostty/more/colors",
        // Back to the first file, and to itself.
        "config-file = ../config\nconfig-file = colors\n\
         cursor-style = bar\ncursor-style-blink = false\ncursor-opacity = 0.5\n\
         window-padding-x = 4,8\nwindow-padding-y = 900\nwindow-padding-y = 300\n\
         adjust-cell-height = 20%\nunfocused-split-opacity = 0.05\n\
         mouse-hide-while-typing\nfocus-follows-mouse = true\nmacos-option-as-alt = left\n",
    );
    computer.write(
        "resources/themes/My Theme",
        "background = #101010\nforeground = #eeeeee\npalette = 1=#ff0000\npalette = 2=#111111\n\
         font-size = 99\n",
    );
    let (settings, left_out) = computer.applied(Source::Ghostty);
    assert_eq!(settings.terminal_dark_theme, "My Theme (Ghostty)");
    assert_eq!(settings.terminal_light_theme, "My Theme (Ghostty)");
    let colors = palette(&settings, "My Theme (Ghostty)");
    assert_eq!((colors.background, colors.foreground), (0x101010, 0xeeeeee));
    // What is written in the configuration is laid over its theme.
    assert_eq!((colors.ansi[1], colors.ansi[2]), (0xff0000, 0x00ff00));
    assert_eq!((colors.cursor, colors.selection), (0xaabbcc, 0x525252));
    assert_eq!(settings.terminal_font_family, "Code Font");
    assert_eq!(settings.terminal_font_size, 15.5);
    assert_eq!(settings.cursor_shape, "bar");
    assert!(!settings.cursor_blink);
    assert_eq!(settings.terminal_feel.cursor_opacity, 0.5);
    assert!(settings.terminal_feel.hide_mouse && settings.terminal_feel.focus_follows_mouse);
    // Within what Ruca's own settings go to.
    assert_eq!(
        (settings.terminal_padding_x, settings.terminal_padding_y),
        (6., 32.)
    );
    assert_eq!(
        (
            settings.terminal_line_height,
            settings.inactive_pane_opacity
        ),
        (1.2, 0.15)
    );
    assert!(!settings.option_as_alt);
    let expected = [
        "command",
        "env",
        "gone (not found)",
        "keybind",
        "macos-option-as-alt",
        "palette (Ruca has its first 16 colors)",
    ];
    let mut left_out = left_out;
    left_out.sort_unstable();
    assert_eq!(left_out, expected);
    assert!(!computer.path("ran").exists());

    // The later of the places counts, and XDG_CONFIG_HOME moves the first one.
    computer
        .variables
        .insert("XDG_CONFIG_HOME", computer.path("xdg").into());
    computer.write(
        "xdg/ghostty/config.ghostty",
        "font-size = 11\ncursor-style = block\n",
    );
    let mac = "Library/Application Support/com.mitchellh.ghostty/config";
    computer.write(mac, "font-size = 12\n");
    let import = computer.read(Source::Ghostty).unwrap();
    assert_eq!(import.files.len(), 2);
    assert!(
        import.files.iter().all(|file| file.starts_with('~')),
        "{:?}",
        import.files
    );
    assert_eq!(computer.applied(Source::Ghostty).0.terminal_font_size, 12.);
}

#[test]
fn a_ghostty_theme_is_looked_for_by_its_name_only() {
    let computer = Computer::new();
    computer.write("outside", "background = #010203\n");
    computer.write(
        "resources/themes/Paper",
        "background = #ffffff\nforeground = #000000\n",
    );
    computer.write(
        "resources/themes/Night",
        "background = #000000\nforeground = #ffffff\n",
    );
    let theme = |line: &str| {
        computer.write(GHOSTTY, format!("theme = {line}\ncursor-style = bar\n"));
        let (settings, left_out) = computer.applied(Source::Ghostty);
        assert_eq!(settings.cursor_shape, "bar");
        (settings, left_out)
    };
    let absolute = computer.path("outside").display().to_string();
    let long = "x".repeat(5000);
    for name in [
        "../../outside",
        "../themes/../../outside",
        "..",
        ".",
        &absolute,
        "~/outside",
        "Nowhere",
        &long,
    ] {
        let (settings, left_out) = theme(name);
        assert!(settings.terminal_dark_theme.is_empty(), "{name}");
        assert!(settings.custom_terminal_themes.is_empty());
        assert!(
            left_out.len() == 1 && left_out[0].starts_with("theme ("),
            "{left_out:?}"
        );
        assert!(left_out[0].len() < 200);
    }
    #[cfg(unix)]
    {
        let pipe = computer.path("resources/themes/Pipe");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        assert!(theme("Pipe").0.custom_terminal_themes.is_empty());
        std::os::unix::fs::symlink(
            computer.path("resources/themes"),
            computer.path("resources/themes/Loop"),
        )
        .unwrap();
        assert!(theme("Loop").0.custom_terminal_themes.is_empty());
    }
    computer.write("resources/themes/Huge", vec![b'#'; 300 * 1024]);
    assert!(theme("Huge").0.custom_terminal_themes.is_empty());

    for line in ["light:Paper,dark:Night", "dark: \"Night\", light: Paper"] {
        let (settings, left_out) = theme(line);
        assert_eq!(settings.terminal_dark_theme, "Night (Ghostty)");
        assert_eq!(settings.terminal_light_theme, "Paper (Ghostty)");
        assert_eq!(palette(&settings, "Paper (Ghostty)").background, 0xffffff);
        assert!(left_out.is_empty());
    }
    // The user's own theme comes before one of Ghostty's, one that Ruca has needs neither.
    computer.write(".config/ghostty/themes/Night", "background = #000011\n");
    let (settings, _) = theme("Night");
    assert_eq!(palette(&settings, "Night (Ghostty)").background, 0x000011);
    let (settings, _) = theme("catppuccin-mocha");
    assert_eq!(settings.terminal_dark_theme, "Catppuccin Mocha");
    assert!(settings.custom_terminal_themes.is_empty());
    // Colors without a theme are one.
    computer.write(GHOSTTY, "background = 101820\n");
    let (settings, _) = computer.applied(Source::Ghostty);
    assert_eq!(settings.terminal_light_theme, "Ghostty");
    assert_eq!(palette(&settings, "Ghostty").background, 0x101820);
    // An empty value takes back what was set before, in any file.
    computer.write(
        GHOSTTY,
        "theme = Night\npalette = 1=#111111\nforeground = #222222\nfont-size = 20\n\
         palette =\npalette = 2=#333333\nfont-size = \"\"\ncursor-style =\nconfig-file = more\n",
    );
    computer.write(".config/ghostty/more", "foreground =\n");
    let (settings, left_out) = computer.applied(Source::Ghostty);
    let colors = palette(&settings, "Night (Ghostty)");
    let own = crate::terminal_themes::BUILT_IN[0].palette();
    assert_eq!(colors.foreground, own.foreground);
    assert_eq!((colors.ansi[1], colors.ansi[2]), (own.ansi[1], 0x333333));
    assert_eq!(
        settings.terminal_font_size,
        Settings::default().terminal_font_size
    );
    assert!(left_out.is_empty(), "{left_out:?}");
}

#[test]
fn kitty_brings_what_its_included_files_say() {
    let mut computer = Computer::new();
    computer.write(
        KITTY_CONF,
        "font_family      family=\"Code Font\" style=Medium\n\
         font_size 12.0\n\
         include themes/dark.conf\n\
         include ~/shared/${NAME}.conf\n\
         include $UNSET/x.conf\n\
         globinclude parts/*.conf\n\
         globinclude **/x.conf\n\
         geninclude make.sh\n\
         envinclude KITTY_*\n\
         launch sh -c 'touch ran'\n\
         env TOKEN=not-shown\n\
         window_padding_width 1 2\n\
         \\ 3 4\n\
         cursor_shape beam\n\
         cursor_blink_interval 0\n\
         macos_option_as_alt both\n",
    );
    computer.write(
        ".config/kitty/themes/dark.conf",
        // Back to where it came from.
        "include ../kitty.conf\ninclude dark.conf\n\
         background #000011\nforeground #eee\ncolor1 #ff0000 # red\ncolor20 #123456\n",
    );
    computer.variables.insert("NAME", "size".into());
    computer.write("shared/size.conf", "font_size 17\n");
    computer.write(
        ".config/kitty/parts/b.conf",
        "color2 #00ff00\ncolor3 #333333\n",
    );
    computer.write(".config/kitty/parts/a.conf", "color2 #222222\n");
    computer.write(".config/kitty/parts/c.txt", "color2 #999999\n");
    computer.write(".config/kitty/make.sh", "#!/bin/sh\ntouch ran\n");
    let (settings, mut left_out) = computer.applied(Source::Kitty);
    assert_eq!(settings.terminal_dark_theme, "Kitty");
    assert_eq!(settings.terminal_light_theme, "Kitty");
    let colors = palette(&settings, "Kitty");
    assert_eq!((colors.background, colors.foreground), (0x000011, 0xeeeeee));
    assert_eq!(colors.ansi[1..4], [0xff0000, 0x00ff00, 0x333333]);
    assert_eq!(settings.terminal_font_family, "Code Font");
    // The later line counts, and a file is read where its name stands.
    assert_eq!(settings.terminal_font_size, 17.);
    assert_eq!(
        (settings.terminal_padding_x, settings.terminal_padding_y),
        (3., 2.)
    );
    assert_eq!(settings.cursor_shape, "bar");
    assert!(!settings.cursor_blink && settings.option_as_alt);
    left_out.sort_unstable();
    let expected = [
        "$UNSET/x.conf (not found)",
        "color16 and above",
        "env",
        "envinclude",
        "geninclude",
        "globinclude (only * and ? in a file name are known)",
        "launch",
    ];
    assert_eq!(left_out, expected);
    assert!(!computer.path("ran").exists() && !computer.path(".config/kitty/ran").exists());

    // The first folder that has a configuration is the only one.
    computer
        .variables
        .insert("KITTY_CONFIG_DIRECTORY", "~/other".into());
    assert!(computer.read(Source::Kitty).is_err());
    computer.write("other/kitty.conf", "font_family monospace\nfont_size 10\n");
    let (settings, left_out) = computer.applied(Source::Kitty);
    assert_eq!(settings.terminal_font_size, 10.);
    assert!(settings.terminal_dark_theme.is_empty() && settings.terminal_font_family.is_empty());
    assert_eq!(left_out, ["font_family"]);
}

#[test]
fn strange_files_end_and_are_named() {
    let computer = Computer::new();
    assert!(computer.read(Source::Ghostty).is_err());
    assert!(computer.read(Source::Kitty).is_err());
    // Each file includes two that are not there yet: 64 of them are read.
    for n in 0..200 {
        let next = format!(
            "include {}.conf\ninclude {}.conf\nfont_size 11\n",
            2 * n + 1,
            2 * n + 2
        );
        computer.write(&format!(".config/kitty/{n}.conf"), next);
    }
    computer.write(
        KITTY_CONF,
        "include 0.conf\ninclude big.conf\ncursor_shape beam\n",
    );
    let (settings, left_out) = computer.applied(Source::Kitty);
    assert_eq!(
        (settings.terminal_font_size, settings.cursor_shape.as_str()),
        (11., "bar")
    );
    assert!(
        left_out.contains(&"Files after the first 64".to_owned()),
        "{left_out:?}"
    );

    computer.write(".config/kitty/big.conf", "font_size 20\n".repeat(100_000));
    let mut lines = "include big.conf\n".to_owned();
    // Keys without an end, and one that is no name.
    for n in 0..3000 {
        lines.push_str(&format!("key{n} secret\n"));
    }
    lines.push_str("\u{1b}[31m x\n");
    lines.push_str(&"y".repeat(5000));
    computer.write(KITTY_CONF, lines);
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let pipe = computer.path(".config/kitty/pipe.conf");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        let mut text = fs::read_to_string(computer.path(KITTY_CONF)).unwrap();
        text.insert_str(
            0,
            "include pipe.conf\ninclude away.conf\nglobinclude kitt?.conf\n",
        );
        // A configuration that is a link is read, as many keep theirs in one folder.
        computer.write("dotfiles/kitty.conf", text);
        fs::remove_file(computer.path(KITTY_CONF)).unwrap();
        symlink(
            computer.path("dotfiles/kitty.conf"),
            computer.path(KITTY_CONF),
        )
        .unwrap();
        computer.write("dotfiles/away.conf", "cursor_shape underline\n");
        symlink(
            computer.path("dotfiles/away.conf"),
            computer.path(".config/kitty/away.conf"),
        )
        .unwrap();
    }
    let import = computer.read(Source::Kitty).unwrap();
    assert!(
        import
            .left_out
            .contains(&"big.conf (cannot be read)".to_owned())
    );
    assert!(import.left_out.len() <= 100);
    assert!(
        import
            .left_out
            .iter()
            .all(|line| line.len() < 100 && !line.contains("secret"))
    );
    #[cfg(unix)]
    {
        assert!(
            import
                .left_out
                .contains(&"pipe.conf (cannot be read)".to_owned())
        );
        assert_eq!(computer.applied(Source::Kitty).0.cursor_shape, "underline");
    }
}

fn dialog(import: Import, root: &Path) -> io::Result<Harness<'static, Desktop>> {
    let mut h = crate::tests::window(root)?;
    let app = h.state_mut();
    app.page = crate::Page::Settings;
    app.settings_pane = crate::settings::Pane::Terminal;
    app.terminal_import.found = Some(import);
    h.run_steps(4);
    Ok(h)
}

#[test]
fn nothing_changes_before_the_user_has_seen_it_and_agreed() -> io::Result<()> {
    let computer = Computer::new();
    computer.write(
        GHOSTTY,
        "font-size = 16\ntheme = nord\ncommand = fish\ncursor-style = block\n",
    );
    let mut h = dialog(computer.read(Source::Ghostty)?, computer.dir.path())?;
    let before = h.state().settings.clone();
    // The title beside the button of the page.
    assert_eq!(h.get_all_by_label("Import from Ghostty").count(), 2);
    h.get_by_label("Font size: 14 px → 16 px");
    h.get_by_label("Dark theme: App colors → Nord");
    h.get_by_label("command");
    // Only what is not so already.
    assert!(h.query_by_label_contains("Cursor shape:").is_none());
    crate::controls::dialog_tests::gets_low_again(&mut h);
    h.get_by_role_and_label(Role::Button, "Cancel").click();
    h.run_steps(3);
    assert!(h.state().settings == before && h.state().terminal_import.idle());
    assert!(
        h.query_by_label("Import from Ghostty").is_some(),
        "the button of the page"
    );

    h.state_mut().terminal_import.found = Some(computer.read(Source::Ghostty)?);
    h.run_steps(3);
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().settings == before && h.state().terminal_import.idle());
    assert!(
        h.state().page == crate::Page::Settings,
        "Escape closes the dialog alone"
    );

    h.state_mut().terminal_import.found = Some(computer.read(Source::Ghostty)?);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Apply changes")
        .click();
    h.run_steps(3);
    let settings = &h.state().settings;
    assert_eq!(
        (
            settings.terminal_font_size,
            settings.terminal_dark_theme.as_str()
        ),
        (16., "Nord")
    );

    // Again, there is nothing left to take over.
    h.state_mut().terminal_import.found = Some(computer.read(Source::Ghostty)?);
    h.run_steps(3);
    h.get_by_label("No new settings to import. Your settings already match.");
    let button = h.get_by_role_and_label(Role::Button, "Apply changes");
    assert!(egui_kittest::kittest::NodeT::accesskit_node(&button).is_disabled());

    // Other colors under the same name are a change, and overrides are not taken away.
    computer.write(GHOSTTY, "background = #000001\n");
    let mut settings = h.state().settings.clone();
    for change in &computer.read(Source::Ghostty)?.changes {
        (change.set)(&mut settings);
    }
    computer.write(GHOSTTY, "background = #000002\n");
    settings
        .terminal_overrides
        .push(("cursor".into(), "#ffffff".into()));
    h.state_mut().settings = settings;
    h.state_mut().terminal_import.found = Some(computer.read(Source::Ghostty)?);
    h.run_steps(3);
    h.get_by_label("Dark theme: Ghostty → Ghostty (new colors)");
    h.get_by_label("Your color overrides stay on top of the new colors.");
    h.get_by_role_and_label(Role::Button, "Apply changes")
        .click();
    h.run_steps(3);
    let settings = &h.state().settings;
    assert_eq!(settings.custom_terminal_themes.len(), 1);
    assert_eq!(settings.custom_terminal_themes[0].palette.background, 2);
    assert_eq!(settings.terminal_overrides.len(), 1);
    Ok(())
}

#[test]
fn the_button_reads_away_from_the_window_and_says_what_failed() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = crate::tests::window(dir.path())?;
    h.set_size(egui::vec2(1280., 6000.));
    h.state_mut().page = crate::Page::Settings;
    h.state_mut().settings_pane = crate::settings::Pane::Terminal;
    h.run_steps(4);
    // A test has no home folder.
    h.get_by_label("Import from Kitty").click();
    let until = std::time::Instant::now() + Duration::from_secs(60);
    while h.state().error.is_none() {
        assert!(std::time::Instant::now() < until, "no answer");
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        h.state().error.as_deref(),
        Some("No home folder to look in.")
    );
    assert!(h.state().terminal_import.idle());
    Ok(())
}
