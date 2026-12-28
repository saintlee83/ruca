use super::*;
use crate::{controls::spoken::tests::heard, state::Settings, terminal::MONO};
use eframe::egui::{self, Event, FontFamily, Key, Modifiers, vec2};
use egui_kittest::{Harness, kittest::Queryable};
use std::{fs, io, time::Instant};

/// A name in a font file: its number, its language and its text.
type Name<'a> = (u16, u16, &'a str);
const ENGLISH: u16 = 0x409;
const KOREAN: u16 = 0x412;

/// A font file with these tables that begins at `base` of a file.
fn sfnt(base: usize, tables: &[(&[u8], Vec<u8>)]) -> Vec<u8> {
    let mut head = vec![0, 1, 0, 0, 0, tables.len() as u8, 0, 0, 0, 0, 0, 0];
    let mut body = vec![];
    let first = base + 12 + tables.len() * 16;
    for (tag, data) in tables {
        head.extend_from_slice(tag);
        head.extend([0; 4]);
        for number in [first + body.len(), data.len()] {
            head.extend((number as u32).to_be_bytes());
        }
        body.extend(data);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    head.extend(body);
    head
}

/// The table with a font's names. `mac` is for the old encoding of macOS.
fn names(names: &[Name], mac: bool) -> Vec<u8> {
    let (mut records, mut texts) = (vec![], vec![]);
    for (id, language, text) in names {
        let bytes: Vec<u8> = if mac {
            text.bytes().collect()
        } else {
            text.encode_utf16().flat_map(u16::to_be_bytes).collect()
        };
        let platform = if mac { [1, 0, 0] } else { [3, 1, *language] };
        let place = [*id, bytes.len() as u16, texts.len() as u16];
        records.extend(platform.into_iter().chain(place).flat_map(u16::to_be_bytes));
        texts.extend(bytes);
    }
    let count = names.len() as u16;
    let head = [0, count, 6 + count * 12].map(u16::to_be_bytes).concat();
    [head, records, texts].concat()
}

/// The table with a font's weight and its slant.
fn metrics(weight: u16, italic: bool) -> Vec<u8> {
    let mut table = vec![0; 96];
    table[4..6].copy_from_slice(&weight.to_be_bytes());
    table[7] = 5;
    table[63] = italic.into();
    table
}

/// JetBrains Mono with other names and another weight.
pub(crate) fn font(called: &[Name], weight: u16) -> Vec<u8> {
    let count = short(MONO, 4).unwrap() as usize;
    let tables: Vec<_> = MONO[12..12 + count * 16]
        .chunks(16)
        .map(|entry| {
            let (at, length) = (long(entry, 8).unwrap(), long(entry, 12).unwrap());
            let mut data = MONO[at as usize..(at + length) as usize].to_vec();
            match &entry[..4] {
                b"name" => data = names(called, false),
                b"OS/2" => data[4..6].copy_from_slice(&weight.to_be_bytes()),
                _ => {}
            }
            (&entry[..4], data)
        })
        .collect();
    sfnt(0, &tables)
}

/// Makes the fonts in `folder` those of this window's computer.
pub(crate) fn install(ctx: &Context, folder: &Path) {
    let mut found = vec![];
    files(folder, MAX_DEPTH, &mut found);
    let installed = Arc::new(Installed::read(found));
    ctx.data_mut(|d| d.insert_temp(installed_id(), installed));
}

/// Steps until the settings' fonts are in use.
pub(crate) fn wait(h: &mut Harness<'_, Desktop>) {
    let until = Instant::now() + Duration::from_secs(90);
    loop {
        h.step();
        if !outcomes(&h.ctx).loading {
            break;
        }
        assert!(Instant::now() < until, "the fonts were not read");
        std::thread::sleep(Duration::from_millis(10));
    }
    h.run_steps(2);
}

fn read(folder: &Path) -> Installed {
    let mut found = vec![];
    files(folder, MAX_DEPTH, &mut found);
    Installed::read(found)
}

fn suggested(installed: &Installed, typed: &str) -> Vec<String> {
    let found = installed.suggest(typed).into_iter();
    found.map(|family| family.name.clone()).collect()
}

#[test]
fn fonts_are_known_by_the_names_inside_their_files() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let nested = dir.path().join("one/two");
    fs::create_dir_all(&nested)?;
    let medium = [
        (1, ENGLISH, "Code Font Medium"),
        (2, ENGLISH, "Regular"),
        (4, ENGLISH, "Code Font Medium"),
        (6, ENGLISH, "CodeFont-Medium"),
        (16, ENGLISH, "Code Font"),
        (17, ENGLISH, "Medium"),
    ];
    let only = |called: &[Name], weight, italic| {
        sfnt(
            0,
            &[
                (b"OS/2", metrics(weight, italic)),
                (b"name", names(called, false)),
            ],
        )
    };
    fs::write(nested.join("a1b2.ttf"), only(&medium, 500, false))?;
    let bold = [(1, ENGLISH, "Code Font"), (2, ENGLISH, "Bold")];
    fs::write(dir.path().join("zz.OTF"), only(&bold, 700, false))?;
    fs::write(dir.path().join("italic.ttf"), only(&bold, 400, true))?;
    let hangul = [(1, KOREAN, "나눔시험"), (1, ENGLISH, "NanumTest")];
    fs::write(dir.path().join("nt.ttf"), only(&hangul, 400, false))?;
    // A collection, whose tables are found from the beginning of the file.
    let mut pack = b"ttcf\0\x01\0\0\0\0\0\x02\0\0\0\x14".to_vec();
    let one = |base, name| sfnt(base, &[(b"name", names(&[(1, ENGLISH, name)], false))]);
    let first = one(20, "Pack One");
    pack.extend((20 + first.len() as u32).to_be_bytes());
    pack.extend(&first);
    pack.extend(one(pack.len(), "Pack Two"));
    fs::write(dir.path().join("pack.ttc"), pack)?;
    // The file of a font of old macOS, and one that the system keeps to itself.
    let old = [(1, 0, "Old Mac"), (2, 0, "Bold")];
    fs::write(
        dir.path().join("old.ttf"),
        sfnt(0, &[(b"name", names(&old, true))]),
    )?;
    let hidden = [(1, ENGLISH, ".System Text")];
    fs::write(dir.path().join("hidden.ttf"), only(&hidden, 400, false))?;

    let installed = read(dir.path());
    let path = |name: &str, weight| installed.face(name, weight).map(|f| f.path.clone());
    let family = |name: &str| installed.family(name).map(|f| f.name.as_str());
    assert_eq!(path("code font", 400), Some(nested.join("a1b2.ttf")));
    assert_eq!(path("CodeFont", 700), Some(dir.path().join("zz.OTF")));
    assert_eq!(
        installed.family("Code Font").unwrap().weights(),
        ["Medium", "Bold"]
    );
    // By the full, the PostScript and the file's name, as settings of before have them.
    for name in ["Code Font Medium", "CodeFont-Medium", "a1b2"] {
        assert_eq!(path(name, 700), Some(nested.join("a1b2.ttf")), "{name}");
    }
    for name in ["나눔시험", "나눔 시험", "NanumTest", "nanum test"] {
        assert_eq!(family(name), Some("NanumTest"), "{name}");
    }
    let hangul = installed.family("나눔시험").unwrap();
    assert_eq!(hangul.hangul.as_deref(), Some("나눔시험"));
    let second = installed.face("Pack Two", 400).unwrap();
    assert_eq!((second.index, second.weight), (1, 400));
    assert_eq!(installed.face("Old Mac", 400).unwrap().weight, 700);

    // Two faces with one name beside the family's, for programs that know no more than four.
    let shared = |style| {
        [
            (1, ENGLISH, "Shared NF"),
            (2, ENGLISH, style),
            (16, ENGLISH, "Shared Nerd Font"),
        ]
    };
    let folder = dir.path().join("shared");
    fs::create_dir(&folder)?;
    for (file, style, weight, italic) in [
        ("SharedNerd-Bold.ttf", "Bold", 700, false),
        ("SharedNerd-Italic.ttf", "Italic", 400, true),
        ("SharedNerd-Regular.ttf", "Regular", 400, false),
    ] {
        fs::write(folder.join(file), only(&shared(style), weight, italic))?;
    }
    let shared = read(&folder);
    let file = |name: &str, weight| shared.face(name, weight).map(|f| f.path.clone());
    // By that name, and by the beginning of the files' names, as Ruca looked for one before.
    for name in ["Shared NF", "SharedNerd", "Shared Nerd Font"] {
        for (weight, found) in [(400, "Regular"), (700, "Bold"), (300, "Regular")] {
            let found = folder.join(format!("SharedNerd-{found}.ttf"));
            assert_eq!(file(name, weight), Some(found), "{name} {weight}");
        }
    }
    assert_eq!(file("Shared", 400), None);
    assert_eq!(family(".System Text"), Some(".System Text"));
    assert_eq!(family("Nothing"), None);

    let all = ["Code Font", "NanumTest", "Old Mac", "Pack One", "Pack Two"];
    assert_eq!(suggested(&installed, ""), all);
    assert_eq!(
        suggested(&installed, "o"),
        ["Old Mac", "Code Font", "Pack One", "Pack Two"]
    );
    // A syllable that is not finished finds the name, too.
    for typed in ["나", "낫", "나눔ㅅ", "시험"] {
        let found = suggested(&installed, typed);
        assert_eq!(
            found,
            if typed == "낫" {
                vec![]
            } else {
                vec!["NanumTest"]
            },
            "{typed}"
        );
    }
    Ok(())
}

#[test]
fn a_strange_file_is_no_font_and_a_link_to_a_folder_is_not_followed() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let fonts = dir.path().join("fonts");
    fs::create_dir(&fonts)?;
    let called = [(1, ENGLISH, "Fine")];
    let fine = sfnt(0, &[(b"name", names(&called, false))]);
    fs::write(fonts.join("fine.ttf"), &fine)?;
    for length in [0, 3, 11, 12, 27, fine.len() - 9] {
        fs::write(fonts.join(format!("cut{length}.ttf")), &fine[..length])?;
    }
    // Tables, a collection and names that say they are far longer than the file.
    let mut far = fine.clone();
    far[20..24].fill(0xff);
    fs::write(fonts.join("far.ttf"), &far)?;
    let mut long = fine.clone();
    long[24..28].fill(0xff);
    fs::write(fonts.join("long.ttf"), &long)?;
    fs::write(fonts.join("many.ttc"), b"ttcf\0\x01\0\0\xff\xff\xff\xff")?;
    fs::write(fonts.join("text.ttf"), "not a font".repeat(100))?;
    fs::write(fonts.join("notes.txt"), &fine)?;
    fs::create_dir(fonts.join("folder.ttf"))?;
    let outside = dir.path().join("outside");
    fs::create_dir(&outside)?;
    let called = [(1, ENGLISH, "Outside")];
    let other = outside.join("other.ttf");
    fs::write(&other, sfnt(0, &[(b"name", names(&called, false))]))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(&outside, fonts.join("link"))?;
        symlink(&fonts, fonts.join("circle"))?;
        symlink(outside.join("gone.ttf"), fonts.join("gone.ttf"))?;
        let pipe = fonts.join("pipe.ttf");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()?
                .success()
        );
    }
    assert_eq!(suggested(&read(&fonts), ""), ["Fine"]);
    // The file itself can be a link, as some keep their fonts.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&other, fonts.join("linked.ttf"))?;
        assert_eq!(suggested(&read(&fonts), ""), ["Fine", "Outside"]);
    }
    Ok(())
}

/// A window with a workspace whose computer has four fonts, one of them damaged.
fn desktop(root: &Path) -> io::Result<Harness<'static, Desktop>> {
    let folder = root.join("fonts");
    fs::create_dir(&folder)?;
    let save =
        |file: &str, called: &[Name], weight| fs::write(folder.join(file), font(called, weight));
    save("1.ttf", &[(1, ENGLISH, "Code Font")], 400)?;
    save("2.ttf", &[(1, ENGLISH, "Code Font")], 700)?;
    save(
        "3.ttf",
        &[
            (1, ENGLISH, "NanumTest"),
            (1, KOREAN, "나눔시험"),
            (4, ENGLISH, "NanumTest Text"),
        ],
        400,
    )?;
    let mut damaged = font(&[(1, ENGLISH, "Damaged")], 400);
    // Its unit is a character's hundredth: egui would find no room for one.
    let head = damaged.windows(4).position(|tag| tag == b"head").unwrap();
    let at = long(&damaged, head + 8).unwrap() as usize;
    damaged[at + 18..at + 20].copy_from_slice(&16u16.to_be_bytes());
    fs::write(folder.join("4.ttf"), damaged)?;
    let h = crate::tests::window(root)?;
    install(&h.ctx, &folder);
    Ok(h)
}

#[test]
fn a_font_that_cannot_be_used_leaves_the_built_in_one_with_a_note() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = desktop(dir.path())?;
    let chain = |h: &Harness<Desktop>, family: &str| {
        let family = FontFamily::Name(family.into());
        let definitions = h
            .ctx
            .fonts(|fonts| fonts.lock().fonts.definitions().clone());
        definitions
            .families
            .get(&family)
            .cloned()
            .unwrap_or_default()
    };
    wait(&mut h);
    let before = chain(&h, theme::TERMINAL_FAMILY);
    let settings = |h: &mut Harness<Desktop>, terminal: &str, editor: &str, weight: &str| {
        let settings = &mut h.state_mut().settings;
        settings.terminal_font_family = terminal.into();
        settings.editor_font_family = editor.into();
        settings.editor_font_weight = weight.into();
        wait(h);
        let outcomes = outcomes(&h.ctx);
        (outcomes.terminal, outcomes.editor)
    };
    let told = |family, weight, outcome| note(family, weight, outcome, "The terminal font");
    let used = settings(&mut h, "나눔시험", "code font", "Bold");
    assert_eq!(used, (Outcome::Used(400), Outcome::Used(700)));
    assert_eq!(told("code font", "Bold", used.1), None);
    // Characters that the font lacks come from the same fonts as before.
    assert_eq!(chain(&h, theme::TERMINAL_FAMILY), before);
    let editor = chain(&h, theme::EDITOR_FAMILY);
    let shared = h
        .ctx
        .fonts(|f| f.lock().fonts.definitions().families[&FontFamily::Monospace].clone());
    assert_eq!((editor[0].as_str(), &editor[1..]), ("Editor", &shared[..]));
    assert_eq!(
        theme::editor_font(&h.ctx, 13.).family,
        FontFamily::Name(theme::EDITOR_FAMILY.into())
    );

    let used = settings(&mut h, "Code Font", "NanumTest", "Black").1;
    assert_eq!(
        told("NanumTest", "Black", used).as_deref(),
        Some("NanumTest has no Black. Regular is used.")
    );
    // Without a font of its own the editor has the terminal's in another weight.
    assert_eq!(
        settings(&mut h, "Code Font", "", "Bold").1,
        Outcome::Used(700)
    );
    assert_eq!(settings(&mut h, "Code Font", "", "").1, Outcome::Unnamed);

    let used = settings(&mut h, "Damaged", "Gone", "");
    assert_eq!(used, (Outcome::Unusable, Outcome::Missing));
    let note = told("Gone", "", used.1).unwrap();
    assert!(note.starts_with("No installed font is named Gone. The terminal font is used."));
    assert!(
        told("Damaged", "", used.0)
            .unwrap()
            .contains("The file of Damaged is missing or damaged")
    );
    assert!(!theme::editor_family_found(&h.ctx) && !theme::terminal_family_found(&h.ctx));
    h.run_steps(2);
    // A single face by its own name is what was asked for, whatever its weight.
    let (_, weight) = load(&h.ctx, "NanumTest Text", "Bold").ok().unwrap();
    assert_eq!(weight, 700);
    // The one that Ruca brings along is there on every computer.
    let own = settings(&mut h, "JetBrains Mono", "", "");
    assert_eq!(own.0, Outcome::Used(400));
    Ok(())
}

#[test]
fn a_font_with_measures_out_of_reason_is_not_used() {
    // The table, the place of a number in it, and that number.
    let usable = |changes: &[(&[u8; 4], usize, i16)]| {
        let mut bytes = font(&[(1, ENGLISH, "Strange")], 400);
        for (table, at, number) in changes {
            let entry = bytes.windows(4).position(|tag| tag == *table).unwrap();
            let at = long(&bytes, entry + 8).unwrap() as usize + at;
            bytes[at..at + 2].copy_from_slice(&number.to_be_bytes());
        }
        super::usable(&FontData::from_owned(bytes))
    };
    assert!(usable(&[]) && usable(&[(b"OS/2", 72, 300)]));
    // The gap between two lines makes rows of no height, or of very many characters'.
    for gap in [-1320, i16::MIN, i16::MAX] {
        assert!(!usable(&[(b"OS/2", 72, gap)]), "{gap}");
    }
    // Its highest character is one of a thousand units.
    let low = [(b"OS/2", 68, 100), (b"OS/2", 70, -20)];
    let em = |em| [low[0], low[1], (b"head", 18, em)];
    assert!(usable(&em(100)) && !usable(&em(65)));
}

/// A field for a font alone.
fn field_alone(folder: &Path) -> Harness<'static, String> {
    let mut h = Harness::builder()
        .with_size(vec2(500., 500.))
        .build_ui_state(
            |ui, family: &mut String| {
                field(
                    ui,
                    "Editor font family",
                    "Same as terminal font",
                    200.,
                    family,
                );
                ui.add_space(300.);
                ui.button("Elsewhere").clicked();
            },
            "Code Font".to_owned(),
        );
    crate::configure_style(&h.ctx);
    install(&h.ctx, folder);
    h.run_steps(2);
    h
}

fn click(h: &mut Harness<'_, String>, label: &str) {
    let pos = h.get_by_label(label).rect().center();
    for pressed in [true, false] {
        let events = &mut h.input_mut().events;
        events.push(Event::PointerMoved(pos));
        events.push(Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(1);
    }
    h.run_steps(3);
}

fn type_over(h: &mut Harness<'_, String>, text: &str) {
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.run_steps(1);
    h.input_mut().events.push(Event::Text(text.into()));
    h.run_steps(3);
}

#[test]
fn the_field_suggests_installed_fonts_to_the_pointer_and_the_keyboard() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    drop(desktop(dir.path())?);
    let mut h = field_alone(&dir.path().join("fonts"));
    let label = "Editor font family";
    assert!(h.query_by_label("NanumTest, 나눔시험").is_none());
    click(&mut h, label);
    // All of them, until something is typed.
    for name in ["Code Font", "Damaged", "NanumTest, 나눔시험"] {
        h.get_by_label(name);
    }
    click(&mut h, "NanumTest, 나눔시험");
    assert_eq!(h.state(), "NanumTest");
    assert!(h.query_by_label("Damaged").is_none(), "the list is closed");

    // From the font in use one up.
    click(&mut h, label);
    h.key_press(Key::ArrowUp);
    h.run_steps(2);
    assert_eq!(h.state(), "NanumTest", "nothing changes before Enter");
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state(), "Damaged");

    click(&mut h, label);
    type_over(&mut h, "나눔");
    assert!(h.query_by_label("Damaged").is_none());
    assert_eq!(h.state(), "Damaged", "nothing changes while typing");
    h.key_press(Key::ArrowDown);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state(), "NanumTest");

    // Escape leaves everything as it was, another place takes what was typed.
    click(&mut h, label);
    type_over(&mut h, "Other");
    h.get_by_label("No installed font has this name.");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert_eq!(h.state(), "NanumTest");
    click(&mut h, label);
    type_over(&mut h, "Other");
    click(&mut h, "Elsewhere");
    assert_eq!(h.state(), "Other");
    click(&mut h, label);
    type_over(&mut h, "");
    h.key_press(Key::Backspace);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(h.state(), "");
    Ok(())
}

#[test]
fn the_settings_list_the_fonts_and_escape_closes_only_the_list() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let mut h = desktop(dir.path())?;
    h.set_size(vec2(1280., 3000.));
    let app = h.state_mut();
    app.page = crate::Page::Settings;
    app.settings_pane = crate::settings::Pane::Input;
    app.settings.editor_font_family = "NanumTest".into();
    app.settings.editor_font_weight = "Bold".into();
    app.settings.editor_ligatures = terminal::Ligatures::On;
    wait(&mut h);
    h.get_by_label("NanumTest has no Bold. Regular is used.");
    let none = "The font in use has no such signs.";
    assert!(h.query_by_label(none).is_none());
    let role = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(role, "Editor font family").focus();
    h.run_steps(5);
    h.get_by_label("Damaged");
    h.key_press(Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Damaged").is_none());
    assert!(h.state().page == crate::Page::Settings);
    assert_eq!(h.state().settings.editor_font_family, "NanumTest");
    // What was typed when the page went away does not come back later.
    let role = egui::accesskit::Role::TextInput;
    h.get_by_role_and_label(role, "Editor font family").focus();
    h.run_steps(5);
    h.input_mut().events.push(Event::Text("Half".into()));
    h.run_steps(2);
    h.state_mut().settings_pane = crate::settings::Pane::Terminal;
    h.run_steps(6);
    h.state_mut().settings.editor_font_family = "Code Font".into();
    h.state_mut().settings_pane = crate::settings::Pane::Input;
    h.run_steps(4);
    assert_eq!(h.state().settings.editor_font_family, "Code Font");
    // egui's own font for code.
    h.state_mut().settings.editor_font_family.clear();
    h.state_mut().settings.editor_font_weight.clear();
    wait(&mut h);
    h.get_by_label(none);
    Ok(())
}

#[test]
fn settings_of_an_older_ruca_name_the_same_fonts() {
    let old = r#"{"editor_font_family":"Code Font","terminal_font_weight":"Bold"}"#;
    let settings: Settings = serde_json::from_str(old).unwrap();
    let wanted = Wanted::new(&settings);
    assert_eq!(wanted.editor, ("Code Font".to_owned(), String::new()));
    assert_eq!(settings.editor_font_size, crate::editor_text::SIZE);
    assert_eq!(settings.editor_line_height, 1.);
    assert!(settings.newer.is_empty());
    // Only an empty editor font follows the terminal's.
    let old = r#"{"terminal_font_family":"Fira Code, monospace","editor_font_weight":"Light"}"#;
    let settings: Settings = serde_json::from_str(old).unwrap();
    let wanted = Wanted::new(&settings);
    assert_eq!(wanted.editor, ("Fira Code".to_owned(), "Light".to_owned()));
}

#[test]
fn the_marked_font_is_said_with_both_its_names() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    drop(desktop(dir.path())?);
    let mut h = field_alone(&dir.path().join("fonts"));
    let label = "Editor font family";
    h.get_by_label(label).focus();
    assert_eq!(heard(&mut h, 8), ["Code Font, 1 of 3"]);
    h.key_press(Key::ArrowUp);
    assert_eq!(heard(&mut h, 8), ["NanumTest, 나눔시험, 3 of 3"]);
    h.input_mut().events.push(Event::Text("zz".into()));
    assert_eq!(heard(&mut h, 8), ["No installed font has this name."]);
    Ok(())
}
