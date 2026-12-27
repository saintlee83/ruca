//! Request CLIPBOARD, never PRIMARY. XFixes also invalidates a request
//! when the same window takes ownership again with a new item.
use super::{
    Duration, Instant, MAX_BYTES, OFFER_TIMEOUT, Reader, TRANSFER_TIMEOUT, append, changed,
    expired, io,
};
use x11rb::{
    COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT, CURRENT_TIME, NONE,
    connection::Connection,
    protocol::{
        Event,
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::{
            Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, GetPropertyReply,
            Property, Window, WindowClass,
        },
    },
    rust_connection::RustConnection,
};

struct Selection {
    connection: RustConnection,
    window: Window,
    owner: Window,
    clipboard: Atom,
    property: Atom,
}

impl Selection {
    fn atom(&self, name: &[u8]) -> io::Result<Atom> {
        Ok(self
            .connection
            .intern_atom(false, name)
            .map_err(io::Error::other)?
            .reply()
            .map_err(io::Error::other)?
            .atom)
    }

    fn event(&self, end: Instant, matches: impl Fn(&Event) -> bool) -> io::Result<()> {
        while Instant::now() < end {
            match self.connection.poll_for_event().map_err(io::Error::other)? {
                Some(Event::XfixesSelectionNotify(_)) => return Err(changed()),
                Some(event) if matches(&event) => return Ok(()),
                Some(Event::SelectionNotify(n)) if n.property == NONE => {
                    return Err(io::Error::other("Clipboard owner declined the transfer."));
                }
                None => std::thread::sleep(Duration::from_millis(2)),
                _ => {}
            }
        }
        Err(expired())
    }

    fn verify(&self) -> io::Result<()> {
        // The round trip orders all preceding ownership notifications before
        // this check. Only this short-lived selection uses the connection.
        if self
            .connection
            .get_selection_owner(self.clipboard)
            .map_err(io::Error::other)?
            .reply()
            .map_err(io::Error::other)?
            .owner
            != self.owner
        {
            return Err(changed());
        }
        while let Some(event) = self.connection.poll_for_event().map_err(io::Error::other)? {
            if matches!(event, Event::XfixesSelectionNotify(_)) {
                return Err(changed());
            }
        }
        Ok(())
    }

    fn property(&self, limit: usize) -> io::Result<GetPropertyReply> {
        let reply = self
            .connection
            .get_property(
                true,
                self.window,
                self.property,
                AtomEnum::ANY,
                0,
                limit.div_ceil(4) as u32,
            )
            .map_err(io::Error::other)?
            .reply()
            .map_err(io::Error::other)?;
        if reply.bytes_after != 0 || reply.value.len() > limit {
            return Err(io::Error::other(
                "Clipboard data exceeds the transfer limit.",
            ));
        }
        Ok(reply)
    }

    fn request(&self, target: Atom, limit: usize, end: Instant) -> io::Result<GetPropertyReply> {
        self.verify()?;
        self.connection
            .convert_selection(
                self.window,
                self.clipboard,
                target,
                self.property,
                CURRENT_TIME,
            )
            .map_err(io::Error::other)?
            .check()
            .map_err(io::Error::other)?;
        self.event(end, |event| {
            matches!(event, Event::SelectionNotify(n)
                if n.requestor == self.window && n.selection == self.clipboard
                    && n.target == target && n.property == self.property)
        })?;
        self.property(limit)
    }

    fn transfer(self, target: Atom) -> io::Result<Vec<u8>> {
        let end = Instant::now() + TRANSFER_TIMEOUT;
        let property = self.request(target, MAX_BYTES, end)?;
        let bytes = receive(property, target, self.atom(b"INCR")?, |limit| {
            self.event(end, |event| {
                matches!(event, Event::PropertyNotify(p)
                    if p.window == self.window && p.atom == self.property
                        && p.state == Property::NEW_VALUE)
            })?;
            self.property(limit)
        })?;
        self.verify()?;
        Ok(bytes)
    }
}

// ICCCM incremental transfers declare a lower bound, then deliver one
// property at a time. Free the property before awaiting its next value.
fn receive(
    first: GetPropertyReply,
    target: Atom,
    incr: Atom,
    mut next: impl FnMut(usize) -> io::Result<GetPropertyReply>,
) -> io::Result<Vec<u8>> {
    if first.type_ == target && first.format == 8 {
        return Ok(first.value);
    }
    if first.type_ != incr || first.format != 32 || first.value.len() != 4 {
        return Err(changed());
    }
    let hint = u32::from_ne_bytes(first.value[..4].try_into().unwrap()) as usize;
    if hint > MAX_BYTES {
        return Err(io::Error::other("The clipboard image exceeds 64 MiB."));
    }
    let mut data = Vec::new();
    loop {
        let part = next(MAX_BYTES - data.len())?;
        if part.type_ != target || part.format != 8 || part.bytes_after != 0 {
            return Err(changed());
        }
        if part.value.is_empty() {
            return if data.len() >= hint {
                Ok(data)
            } else {
                Err(io::Error::other("Incomplete clipboard image."))
            };
        }
        append(&mut data, &part.value)?;
    }
}

pub(super) fn offer(pick: super::Pick) -> io::Result<Option<Reader>> {
    let (connection, screen) = RustConnection::connect(None).map_err(io::Error::other)?;
    let window = connection.generate_id().map_err(io::Error::other)?;
    let root = connection.setup().roots[screen].root;
    connection
        .create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_ONLY,
            COPY_FROM_PARENT,
            &CreateWindowAux::default().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .map_err(io::Error::other)?
        .check()
        .map_err(io::Error::other)?;
    let mut s = Selection {
        connection,
        window,
        owner: NONE,
        clipboard: NONE,
        property: NONE,
    };
    s.clipboard = s.atom(b"CLIPBOARD")?;
    s.property = s.atom(b"RUCA_CLIPBOARD")?;
    // A change that reuses an owner window is otherwise indistinguishable.
    let _version = s
        .connection
        .xfixes_query_version(1, 0)
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?;
    s.connection
        .xfixes_select_selection_input(
            window,
            s.clipboard,
            SelectionEventMask::SET_SELECTION_OWNER
                | SelectionEventMask::SELECTION_WINDOW_DESTROY
                | SelectionEventMask::SELECTION_CLIENT_CLOSE,
        )
        .map_err(io::Error::other)?
        .check()
        .map_err(io::Error::other)?;
    s.owner = s
        .connection
        .get_selection_owner(s.clipboard)
        .map_err(io::Error::other)?
        .reply()
        .map_err(io::Error::other)?
        .owner;
    if s.owner == NONE {
        return Ok(None);
    }
    let targets = s.request(s.atom(b"TARGETS")?, 1024, Instant::now() + OFFER_TIMEOUT)?;
    if targets.type_ != u32::from(AtomEnum::ATOM) {
        return Ok(None);
    }
    let Some(targets) = targets.value32() else {
        return Ok(None);
    };
    let ids: Vec<_> = targets.collect();
    let names = ids
        .iter()
        .map(|&atom| {
            let reply = s
                .connection
                .get_atom_name(atom)
                .map_err(io::Error::other)?
                .reply()
                .map_err(io::Error::other)?;
            Ok(String::from_utf8_lossy(&reply.name).into_owned())
        })
        .collect::<io::Result<Vec<_>>>()?;
    let Some(index) = pick(&names) else {
        return Ok(None);
    };
    let target = ids[index];
    Ok(Some(Box::new(move || s.transfer(target))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(data: &[u8]) -> GetPropertyReply {
        GetPropertyReply {
            format: 8,
            type_: 1,
            value: data.to_vec(),
            ..Default::default()
        }
    }
    fn incr(size: u32) -> GetPropertyReply {
        GetPropertyReply {
            format: 32,
            type_: 2,
            value: size.to_ne_bytes().to_vec(),
            ..Default::default()
        }
    }

    #[test]
    fn regular_and_incremental_properties_keep_order_and_reject_size_or_owner_changes()
    -> io::Result<()> {
        assert_eq!(
            receive(chunk(b"abc"), 1, 2, |_| panic!("single property"))?,
            b"abc"
        );
        let mut parts = [chunk(b"abc"), chunk(b"def"), chunk(b"")].into_iter();
        let mut limits = vec![];
        let output = receive(incr(6), 1, 2, |limit| {
            limits.push(limit);
            Ok(parts.next().unwrap())
        })?;
        assert_eq!(output, b"abcdef");
        assert_eq!(limits, [MAX_BYTES, MAX_BYTES - 3, MAX_BYTES - 6]);
        assert!(
            receive(incr(MAX_BYTES as u32 + 1), 1, 2, |_| panic!(
                "excessive input"
            ))
            .is_err()
        );
        assert!(receive(incr(1), 1, 2, |_| Ok(chunk(b""))).is_err());
        assert!(receive(incr(1), 1, 2, |_| Err(changed())).is_err());
        assert!(
            receive(incr(1), 1, 2, |_| Ok(GetPropertyReply {
                type_: 3,
                ..chunk(b"a")
            }))
            .is_err()
        );
        assert!(
            receive(incr(1), 1, 2, |_| Ok(GetPropertyReply {
                bytes_after: 1,
                ..chunk(b"a")
            }))
            .is_err()
        );
        Ok(())
    }
}
