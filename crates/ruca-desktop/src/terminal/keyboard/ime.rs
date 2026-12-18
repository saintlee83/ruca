//! One native IME stream belongs to the terminal that drew its candidate.
//! A focus change can precede the platform's final Commit or Disabled.
use eframe::egui::{Context, Event, Id, ImeEvent, Key};
use std::sync::Arc;

fn owner_key(ctx: &Context) -> Id {
    ctx.viewport_id().0.with("terminal-ime-owner")
}

pub(super) fn owner(ctx: &Context) -> Option<Id> {
    let key = owner_key(ctx);
    ctx.data(|d| d.get_temp(key))
}

fn cancelled_key(ctx: &Context) -> Id {
    ctx.viewport_id().0.with("terminal-ime-cancelled")
}

// Only discard the end of the previous terminal's composition. A new
// Enabled starts fresh, even in the same batch as the abandoned commit.
fn discard_tail(ctx: &Context) {
    let key = cancelled_key(ctx);
    if !ctx.data(|d| d.get_temp::<bool>(key).is_some()) {
        return;
    }
    let mut cancelled = true;
    ctx.input_mut(|i| {
        // Enter may be reported immediately before or after the late
        // commit. Never take Enter from an ordinary text-only batch.
        let mut confirming = i
            .events
            .iter()
            .find_map(|event| match event {
                Event::Ime(ImeEvent::Preedit(_) | ImeEvent::Commit(_)) => Some(true),
                Event::Ime(_) | Event::Text(_) | Event::Paste(_) => Some(false),
                _ => None,
            })
            .unwrap_or(false);
        i.events.retain(|event| match event {
            Event::Ime(ImeEvent::Enabled) => {
                confirming = false;
                cancelled = false;
                true
            }
            Event::Ime(ImeEvent::Disabled) => {
                confirming = false;
                !std::mem::take(&mut cancelled)
            }
            Event::Ime(ImeEvent::Commit(_)) if cancelled => {
                confirming = true;
                cancelled = false;
                false
            }
            Event::Ime(ImeEvent::Preedit(_)) if cancelled => {
                confirming = true;
                false
            }
            Event::Key {
                key: Key::Enter,
                pressed: true,
                modifiers,
                ..
            } if confirming && modifiers.is_none() => false,
            Event::Text(_) | Event::Paste(_) | Event::Cut | Event::Key { pressed: true, .. } => {
                confirming = false;
                true
            }
            _ => true,
        });
    });
    if !cancelled {
        ctx.data_mut(|d| d.remove::<bool>(key));
    }
}

fn cancel(ctx: &Context) {
    let key = cancelled_key(ctx);
    let install = ctx.data_mut(|d| {
        d.insert_temp(key, true);
        let installed = d.get_temp_mut_or_default::<bool>(Id::new("terminal-ime-filter"));
        !std::mem::replace(installed, true)
    });
    if install {
        // The next recipient can be an ordinary editor or the settings
        // search box. Remove trailing IME events before widgets see them.
        ctx.on_begin_pass("terminal-ime", Arc::new(discard_tail));
    }
}

/// A tab shortcut can change focus during this very pass, before the
/// previous owner has been retired at the end of the frame.
pub(in crate::terminal) fn before_input(ctx: &Context, field: Id) {
    let Some(owner) = owner(ctx) else {
        return;
    };
    // A very short loss and return of OS focus can arrive in one batch,
    // in which case Response::has_focus() only reports the final state.
    let lost = ctx.input(|i| {
        i.events
            .iter()
            .find_map(|event| match event {
                Event::WindowFocused(false) => Some(true),
                Event::Ime(ImeEvent::Commit(_) | ImeEvent::Disabled) => Some(false),
                _ => None,
            })
            .unwrap_or(false)
    });
    if owner != field || lost {
        cancel(ctx);
        discard_tail(ctx);
    }
}

pub(super) fn finish(ctx: &Context, previous: Option<Id>, current: Option<Id>, ended: bool) {
    let key = owner_key(ctx);
    if let Some(input) = current {
        ctx.data_mut(|d| d.insert_temp(key, input));
    } else if previous.is_some() {
        ctx.data_mut(|d| d.remove::<Id>(key));
        if !ended {
            cancel(ctx);
        }
    }
}
