//! Resolve physical desktop shortcuts using the current Mac keyboard layout.
//! Keep the preference subprocess off the UI thread and the input source on it.
use super::{Key, Modifiers, egui};
use crate::job::Job;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
mod macos;

const ROW: [u16; 9] = [18, 19, 20, 21, 23, 22, 26, 28, 25];
type Physical = Vec<(Modifiers, usize)>;
type Layout = [Option<char>; 9];
type Chords = Vec<(Modifiers, Key)>;

pub(super) fn captured(json: &serde_json::Value) -> Physical {
    let (shift, ctrl, alt, cmd) = (0x2_0000, 0x4_0000, 0x8_0000, 0x10_0000);
    let small = |value: &serde_json::Value| value.as_u64().filter(|n| *n <= 0xffff_ffff);
    (118..=126)
        .filter_map(|id: u32| {
            let entry = &json["AppleSymbolicHotKeys"][id.to_string().as_str()];
            let value = &entry["value"];
            let [character, code, mask] = value["parameters"].as_array()?.as_slice() else {
                return None;
            };
            let [_, code, mask] = [small(character)?, small(code)?, small(mask)?];
            let standard = entry["enabled"] == true && value["type"] == "standard";
            if !standard || mask & !(shift | ctrl | alt | cmd) != 0 {
                return None;
            }
            let position = ROW.iter().position(|&c| u64::from(c) == code)?;
            let modifiers = Modifiers {
                alt: mask & alt != 0,
                ctrl: mask & ctrl != 0,
                shift: mask & shift != 0,
                mac_cmd: false,
                command: mask & cmd != 0,
            };
            Some((modifiers, position))
        })
        .collect()
}

fn read() -> std::io::Result<Physical> {
    if cfg!(test) || !cfg!(target_os = "macos") {
        return Ok(vec![]);
    }
    // Exported live, as Orca reads it: the file on disk may be behind.
    let out = std::process::Command::new("/bin/sh")
        .args([
            "-c",
            "/usr/bin/defaults export com.apple.symbolichotkeys - \
             | /usr/bin/plutil -convert json -o - -",
        ])
        .output()?;
    Ok(captured(&serde_json::from_slice(&out.stdout)?))
}

pub(super) fn resolve(physical: &[(Modifiers, usize)], row: Layout) -> Chords {
    physical
        .iter()
        .filter_map(|&(modifiers, position)| {
            let digit = row.get(position).copied().flatten()?;
            if !matches!(digit, '1'..='9') {
                return None;
            }
            Some((modifiers, Key::from_name(&digit.to_string())?))
        })
        .collect()
}

fn current_row() -> Layout {
    #[cfg(target_os = "macos")]
    {
        macos::read()
    }
    #[cfg(not(target_os = "macos"))]
    {
        [None; 9]
    }
}

#[derive(Default)]
pub(crate) struct Probe {
    reading: Option<Job<Physical>>,
    pending: bool,
    physical: Physical,
    layout: Option<Instant>,
}

impl Probe {
    pub(crate) fn update(&mut self, ctx: &egui::Context, shown: &mut Option<Chords>) {
        self.pending |= ctx.input(|i| i.events.contains(&egui::Event::WindowFocused(true)));
        if let Some(result) = self.reading.as_ref().and_then(Job::poll) {
            self.reading = None;
            // A return from System Settings during a read invalidates
            // that result. Coalesce any number of returns into one retry.
            if !self.pending {
                self.physical = result.unwrap_or_default();
                self.layout = None;
                if self.physical.is_empty() {
                    *shown = Some(vec![]);
                }
            }
        }
        if self.pending && self.reading.is_none() {
            self.pending = false;
            self.layout = None;
            self.physical.clear();
            *shown = None;
        }
        if !self.physical.is_empty() {
            let visible = ctx.input(|i| i.focused && i.viewport().minimized != Some(true));
            let interval = Duration::from_secs(1);
            if self
                .layout
                .is_none_or(|at| visible && at.elapsed() >= interval)
            {
                *shown = Some(resolve(&self.physical, current_row()));
                self.layout = Some(Instant::now());
            }
            // Input sources can change while the window keeps focus. An
            // otherwise idle Shortcuts page still needs a frame at the
            // original deadline, even after intervening input events.
            if visible && let Some(at) = self.layout {
                ctx.request_repaint_after(interval.saturating_sub(at.elapsed()));
            }
        }
        if shown.is_none() && self.reading.is_none() {
            self.reading = Some(Job::start(ctx, read));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mission_control_schedules_the_next_visible_layout_check_without_input() {
        let ctx = egui::Context::default();
        let mut probe = Probe {
            physical: vec![(Modifiers::CTRL, 0)],
            layout: Some(Instant::now()),
            ..Default::default()
        };
        let mut shown = Some(vec![]);
        let mut frame = |focused, minimized| {
            let mut input = egui::RawInput {
                focused,
                ..Default::default()
            };
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .minimized = Some(minimized);
            ctx.run(input, |ctx| probe.update(ctx, &mut shown))
                .viewport_output[&egui::ViewportId::ROOT]
                .repaint_delay
        };
        for _ in 0..4 {
            frame(true, false);
        }
        let delay = frame(true, false);
        assert!(
            delay > Duration::ZERO && delay <= Duration::from_secs(1),
            "{delay:?}"
        );
        for _ in 0..3 {
            frame(false, false);
        }
        assert!(frame(false, false) > Duration::from_secs(1));
        for _ in 0..3 {
            frame(true, true);
        }
        assert!(frame(true, true) > Duration::from_secs(1));
        assert!(frame(true, false) <= Duration::from_secs(1));
        assert!(probe.reading.is_none());
    }
    #[test]
    fn mission_control_requires_an_unmodified_digit_in_the_same_position() {
        let ctrl = Modifiers::CTRL;
        let shifted = Modifiers::ALT | Modifiers::SHIFT | Modifiers::COMMAND;
        let raw = [(ctrl, 0), (ctrl, 1), (shifted, 3), (ctrl, 8)];
        assert_eq!(
            resolve(&raw, b"123456789".map(|v| Some(v as char))),
            [
                (ctrl, Key::Num1),
                (ctrl, Key::Num2),
                (shifted, Key::Num4),
                (ctrl, Key::Num9)
            ]
        );
        assert_eq!(
            resolve(&raw, b"987654321".map(|v| Some(v as char))),
            [
                (ctrl, Key::Num9),
                (ctrl, Key::Num8),
                (shifted, Key::Num6),
                (ctrl, Key::Num1)
            ]
        );
        // The base characters of a French number row include punctuation.
        assert!(
            resolve(
                &raw,
                ['&', 'é', '"', '\'', '(', '-', 'è', '_', 'ç'].map(Some)
            )
            .is_empty()
        );
        assert!(resolve(&raw, [None; 9]).is_empty());
        assert!(
            resolve(
                &raw,
                ['0', '９', '0', 'ㄴ', '0', '0', '0', '0', ' '].map(Some)
            )
            .is_empty()
        );
    }
    #[test]
    fn mission_control_a_pending_refocus_does_not_publish_an_obsolete_capture() {
        let ctx = egui::Context::default();
        let mut probe = Probe {
            pending: true,
            reading: Some(Job::start(&ctx, || Ok(vec![(Modifiers::CTRL, 0)]))),
            ..Default::default()
        };
        let mut shown = Some(vec![(Modifiers::CTRL, Key::Num9)]);
        let deadline = Instant::now() + Duration::from_secs(4);
        while probe.reading.is_some() {
            probe.update(&ctx, &mut shown);
            assert!(probe.physical.is_empty());
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        assert!(!probe.pending);
        assert_eq!(shown, Some(vec![]));
    }
}
