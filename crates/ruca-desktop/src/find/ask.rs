//! What the keys of Find ask of the page or the tab in front. They are read before it is drawn,
//! and only it knows its search: a field, or the bar of a diff.
use super::enter;
use eframe::egui::{Context, Id, Popup, Response, TextEdit};

/// Who a request is for.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Place {
    /// The page, or the tab that has the keyboard.
    Front,
    /// The Activity list, beside the tabs.
    Activity,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Ask {
    /// To search, with the keyboard in the field.
    Open,
    /// To go on by this many matches, or back if it is negative.
    Step(isize),
}

fn waiting() -> Id {
    Id::new("find-waiting")
}

fn offered() -> Id {
    Id::new("find-offered")
}

fn front() -> Id {
    Id::new("find-in-front")
}

/// Whether the page or the tab that has the keys is drawn now, for what is not told by its tab.
pub(crate) fn in_front(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp(front())).unwrap_or(false)
}

/// Asks it of the search that is drawn there next. One that comes into view later is not meant.
pub(crate) fn ask(ctx: &Context, place: Place, ask: Ask) {
    let now = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| d.insert_temp(waiting(), (place, ask, now)));
    ctx.request_repaint();
}

/// Draws a place, whose search can take what was asked of it. What none takes is dropped.
pub(crate) fn offer<R>(ctx: &Context, place: Place, draw: impl FnOnce() -> R) -> R {
    let now = ctx.cumulative_pass_nr();
    // The palette that asked is gone, but for one more pass egui lets no field below it have the
    // keyboard. It draws both, as for every request.
    let blocked = ctx.memory(|m| m.top_modal_layer().is_some());
    ctx.data_mut(|d| {
        d.insert_temp(front(), place == Place::Front);
        d.remove::<Ask>(offered());
        if let Some((to, ask, asked)) = d.get_temp::<(Place, Ask, u64)>(waiting())
            && to == place
            && !blocked
        {
            d.remove::<(Place, Ask, u64)>(waiting());
            if asked + 2 >= now {
                d.insert_temp(offered(), ask);
            }
        }
    });
    let drawn = draw();
    ctx.data_mut(|d| {
        d.remove::<bool>(front());
        d.remove::<Ask>(offered());
    });
    drawn
}

/// Takes the request for the search whose field is `own`. As in Orca, any other text field that
/// has the keyboard keeps it, and so does an open menu.
pub(crate) fn asked(ctx: &Context, own: Id) -> Option<Ask> {
    let ask = ctx.data_mut(|d| {
        let ask = d.get_temp::<Ask>(offered());
        d.remove::<Ask>(offered());
        ask
    })?;
    let other = ctx.memory(|m| m.focused()).filter(|id| *id != own);
    let typing = other.is_some_and(|id| TextEdit::load_state(ctx, id).is_some());
    (!typing && !Popup::is_any_open(ctx)).then_some(ask)
}

/// Makes a field the one that Find goes to on its page. The first of a page is the one.
pub(crate) fn page_field(field: &Response, text: &str) {
    let ctx = &field.ctx;
    let composed = field.id.with("composed");
    if let Some(open) = crate::workbench::composition(ctx).0 {
        let own = open && field.has_focus();
        ctx.data_mut(|d| d.insert_temp(composed, own));
    }
    if !field.enabled() || asked(ctx, field.id) != Some(Ask::Open) {
        return;
    }
    // What an input method composes would be lost with another selection.
    if !(field.has_focus() && ctx.data(|d| d.get_temp(composed)).unwrap_or(false)) {
        enter(ctx, field.id, text);
        field.scroll_to_me(None);
    }
}

#[cfg(test)]
mod tests;
