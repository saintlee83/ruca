use super::*;
use x11rb::{
    COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME, NONE,
    connection::Connection,
    protocol::{
        Event,
        xproto::{
            AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
            SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

pub(super) fn publish(key: Zeroizing<String>, ticket: &Ticket) -> io::Result<()> {
    let (c, screen) = RustConnection::connect(None).map_err(io::Error::other)?;
    let window = c.generate_id().map_err(io::Error::other)?;
    c.create_window(
        COPY_DEPTH_FROM_PARENT,
        window,
        c.setup().roots[screen].root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_ONLY,
        COPY_FROM_PARENT,
        &CreateWindowAux::default(),
    )
    .map_err(io::Error::other)?
    .check()
    .map_err(io::Error::other)?;
    let atom = |name: &str| -> io::Result<_> {
        Ok(c.intern_atom(false, name.as_bytes())
            .map_err(io::Error::other)?
            .reply()
            .map_err(io::Error::other)?
            .atom)
    };
    let (selection, targets, hint) = (atom("CLIPBOARD")?, atom("TARGETS")?, atom(HINT)?);
    let types = [
        atom(TYPES[0])?,
        atom(TYPES[1])?,
        atom(TYPES[2])?,
        u32::from(AtomEnum::STRING),
        targets,
        hint,
    ];
    ticket.still_wanted()?;
    c.set_selection_owner(window, selection, CURRENT_TIME)
        .map_err(io::Error::other)?
        .check()
        .map_err(io::Error::other)?;
    let ours = || -> io::Result<bool> {
        Ok(c.get_selection_owner(selection)
            .map_err(io::Error::other)?
            .reply()
            .map_err(io::Error::other)?
            .owner
            == window)
    };
    if !ours()? {
        return Err(io::Error::other(REFUSED));
    }
    let until = ticket.published();
    while !ticket.over(until, Duration::ZERO) {
        let Some(event) = c.poll_for_event().map_err(io::Error::other)? else {
            if ticket.over(until, Duration::from_millis(20)) {
                break;
            }
            continue;
        };
        let ask = match event {
            Event::SelectionClear(_) => break,
            Event::SelectionRequest(ask) if ask.selection == selection && ask.owner == window => {
                ask
            }
            _ => continue,
        };
        if !ours()? || ticket.over(until, Duration::ZERO) {
            break;
        }
        let prop = if ask.property == NONE {
            ask.target
        } else {
            ask.property
        };
        let property = if ask.target == targets {
            c.change_property32(
                PropMode::REPLACE,
                ask.requestor,
                prop,
                AtomEnum::ATOM,
                &types,
            )
            .map_err(io::Error::other)?;
            prop
        } else if types.contains(&ask.target) {
            let data = if ask.target == hint {
                HIDDEN
            } else {
                key.as_bytes()
            };
            c.change_property8(PropMode::REPLACE, ask.requestor, prop, ask.target, data)
                .map_err(io::Error::other)?;
            prop
        } else {
            NONE
        };
        let sent = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: ask.time,
            requestor: ask.requestor,
            selection,
            target: ask.target,
            property,
        };
        c.send_event(false, ask.requestor, EventMask::NO_EVENT, sent)
            .map_err(io::Error::other)?;
        c.flush().map_err(io::Error::other)?;
    }
    Ok(())
}
