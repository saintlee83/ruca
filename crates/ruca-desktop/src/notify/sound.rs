//! One sound choice for onboarding, Settings and incoming notifications.
//! The presets are short, locally generated PCM cues.
use crate::state::Settings;
use eframe::egui;
use std::path::Path;

#[cfg(test)]
mod tests;

const PRESETS: &[(&str, &str, &[u16])] = &[
    ("two-tone", "Two Tone", &[587, 880]),
    ("bong", "Bong", &[196]),
    ("thump", "Thump", &[132, 82]),
    ("blip", "Blip", &[988]),
    ("sonar", "Sonar", &[784, 0, 784]),
    ("blop", "Blop", &[523, 349]),
    ("ding", "Ding", &[1319]),
    ("clack", "Clack", &[1661, 520]),
    ("beep", "Beep", &[735]),
];

fn title(sound: &str) -> String {
    match sound {
        "system" => "System Default".to_owned(),
        "none" => "Silent".to_owned(),
        _ => PRESETS
            .iter()
            .find(|p| p.0 == sound)
            .map(|p| p.1.to_owned())
            .unwrap_or_else(|| {
                let path = Path::new(sound);
                format!(
                    "Custom · {}",
                    path.file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                )
            }),
    }
}

fn volume_control(sound: &str, windows: bool) -> bool {
    !matches!(sound, "system" | "none") && (!windows || PRESETS.iter().any(|p| p.0 == sound))
}

pub(crate) fn chooser(ui: &mut egui::Ui, settings: &mut Settings) {
    let sound = &mut settings.notify_sound;
    let mut choose = false;
    let previous = sound.clone();
    let mut preview = false;
    ui.horizontal_wrapped(|ui| {
        let response = egui::ComboBox::from_id_salt("notification-sound")
            .width(195.)
            .selected_text(title(sound))
            .show_ui(ui, |ui| {
                ui.selectable_value(sound, "system".to_owned(), "System Default");
                ui.selectable_value(sound, "none".to_owned(), "Silent");
                ui.separator();
                for &(id, label, _) in PRESETS {
                    ui.selectable_value(sound, id.to_owned(), label);
                }
                ui.separator();
                choose = ui.selectable_label(false, "Choose custom file").clicked();
            })
            .response;
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_label("Choose notification sound");
            node.set_value(title(sound));
        });
        if !matches!(sound.as_str(), "system" | "none") {
            preview = ui.button("Preview sound").clicked();
        }
    });
    #[cfg(windows)]
    let types = &["wav"][..];
    #[cfg(not(windows))]
    let types = &["aiff", "aif", "wav", "mp3", "m4a", "caf"][..];
    if let Some(file) = crate::picker::file(
        ui.ctx(),
        ui.id().with("notification-sound"),
        choose,
        Some(("Sound", types)),
    ) {
        if let Some(path) = file.to_str() {
            *sound = path.to_owned();
        } else {
            crate::toast::info(ui.ctx(), "Choose a sound with a Unicode file name.");
        }
    }
    let custom = !matches!(sound.as_str(), "system" | "none");
    if volume_control(sound, cfg!(windows)) {
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new("Notification sound volume").size(14.));
            let slider = crate::settings::named(
                ui.add(egui::Slider::new(&mut settings.notify_volume, 0..=100).suffix("%")),
                "Notification sound volume",
            );
            preview |= slider.drag_stopped();
        });
    }
    if custom && (preview || *sound != previous) {
        play(sound, settings.notify_volume, Some(ui.ctx()));
    }
}

#[cfg(test)]
pub(super) fn play(_: &str, _: u8, _: Option<&egui::Context>) {}

// One playback at a time. A burst of completions cannot leave a growing
// queue of sound players or cause a delayed notification storm.
#[cfg(not(test))]
pub(super) fn play(sound: &str, volume: u8, feedback: Option<&egui::Context>) {
    use std::sync::{
        OnceLock,
        mpsc::{SyncSender, sync_channel},
    };
    struct Cue {
        sound: String,
        volume: u8,
        feedback: Option<egui::Context>,
    }
    static PLAYER: OnceLock<SyncSender<Cue>> = OnceLock::new();
    if sound == "none" || (volume == 0 && volume_control(sound, cfg!(windows))) {
        return;
    }
    let tx = PLAYER.get_or_init(|| {
        let (tx, rx) = sync_channel::<Cue>(1);
        let _ = std::thread::Builder::new()
            .name("notification-sound".into())
            .spawn(move || {
                while let Ok(cue) = rx.recv() {
                    if !output(&cue.sound, cue.volume.min(100))
                        && let Some(ctx) = cue.feedback
                    {
                        crate::toast::info(&ctx, "Notification sound could not be played.");
                    }
                }
            });
        tx
    });
    let _ = tx.try_send(Cue {
        sound: sound.to_owned(),
        volume,
        feedback: feedback.cloned(),
    });
}

fn wave(sound: &str, volume: u8) -> Option<Vec<u8>> {
    let &(_, _, notes) = PRESETS.iter().find(|p| p.0 == sound)?;
    const RATE: u32 = 24_000;
    let ms = match sound {
        "thump" | "clack" => 52,
        "blip" | "blop" => 100,
        "bong" | "ding" => 350,
        _ => 158,
    };
    let length = RATE * ms / 1000;
    let size = length * 2 * notes.len() as u32;
    let mut data = Vec::with_capacity(44 + size as usize);
    data.extend_from_slice(b"RIFF");
    data.extend_from_slice(&(36 + size).to_le_bytes());
    data.extend_from_slice(b"WAVEfmt ");
    data.extend_from_slice(&16u32.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&1u16.to_le_bytes());
    data.extend_from_slice(&RATE.to_le_bytes());
    data.extend_from_slice(&(RATE * 2).to_le_bytes());
    data.extend_from_slice(&2u16.to_le_bytes());
    data.extend_from_slice(&16u16.to_le_bytes());
    data.extend_from_slice(b"data");
    data.extend_from_slice(&size.to_le_bytes());
    for &frequency in notes {
        for n in 0..length {
            let phase = std::f32::consts::TAU * f32::from(frequency) * n as f32 / RATE as f32;
            let envelope = (n.min(length - n - 1) as f32 / 120.).min(1.)
                * (-3. * n as f32 / length as f32).exp();
            let sample = phase.sin() + 0.17 * (2. * phase).sin();
            let value = (sample * envelope * 100. * f32::from(volume.min(100))) as i16;
            data.extend_from_slice(&value.to_le_bytes());
        }
    }
    Some(data)
}

#[cfg(all(unix, not(test)))]
fn output(sound: &str, volume: u8) -> bool {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let run = |command: &mut Command| {
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    if sound == "system" {
        #[cfg(target_os = "macos")]
        return run(Command::new("/usr/bin/osascript").args(["-e", "beep"]));
        #[cfg(not(target_os = "macos"))]
        return true; // The Linux desktop handles its default alert.
    }
    let mut temporary;
    let path = if let Some(data) = wave(sound, 100) {
        let Ok(file) = tempfile::Builder::new().suffix(".wav").tempfile() else {
            return false;
        };
        temporary = file;
        if temporary.write_all(&data).is_err() {
            return false;
        }
        temporary.path()
    } else {
        Path::new(sound)
    };
    if !path.is_absolute() || !path.is_file() {
        return false;
    }
    let gain = format!("{:.2}", f32::from(volume) / 100.);
    #[cfg(target_os = "macos")]
    {
        run(Command::new("/usr/bin/afplay")
            .arg("-v")
            .arg(&gain)
            .arg(path))
    }
    #[cfg(not(target_os = "macos"))]
    {
        run(Command::new("pw-play")
            .arg(format!("--volume={gain}"))
            .arg(path))
            || run(Command::new("paplay")
                .arg(format!("--volume={}", u32::from(volume) * 65536 / 100))
                .arg(path))
    }
}

#[cfg(all(windows, not(test)))]
fn output(sound: &str, volume: u8) -> bool {
    use windows_sys::Win32::Media::Audio::{
        PlaySoundW, SND_ALIAS, SND_FILENAME, SND_MEMORY, SND_NODEFAULT, SND_NOSTOP, SND_SYNC,
    };
    let (payload, kind): (Vec<u16>, _) = if let Some(bytes) = wave(sound, volume) {
        (
            bytes
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]))
                .collect(),
            SND_MEMORY,
        )
    } else {
        let (name, kind) = if sound == "system" {
            ("SystemNotification", SND_ALIAS)
        } else if Path::new(sound).is_absolute()
            && !sound.contains('\0')
            && Path::new(sound).is_file()
        {
            (sound, SND_FILENAME)
        } else {
            return false;
        };
        (name.encode_utf16().chain(Some(0)).collect(), kind)
    };
    // SAFETY: Alias and path strings are NUL-terminated. Memory playback
    // receives only complete generated PCM, kept alive until the call returns.
    unsafe {
        PlaySoundW(
            payload.as_ptr(),
            std::ptr::null_mut(),
            kind | SND_SYNC | SND_NODEFAULT | SND_NOSTOP,
        ) != 0
    }
}
