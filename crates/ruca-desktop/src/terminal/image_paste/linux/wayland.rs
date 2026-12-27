//! A short-lived data-control connection for a single explicit paste.
//! Bind only a manager already advertised by the compositor. No watcher,
//! primary-selection request or selection-setting operation is installed.
use super::{Reader, TRANSFER_TIMEOUT, append, changed, expired};
use std::{
    collections::HashMap,
    io::{self, Read},
    os::fd::{AsFd, AsRawFd, BorrowedFd},
    time::Instant,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    backend::ObjectId,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_seat::WlSeat},
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1 as ext_device,
    ext_data_control_manager_v1::ExtDataControlManagerV1 as ExtManager,
    ext_data_control_offer_v1 as ext_offer,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1 as wlr_device,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1 as WlrManager,
    zwlr_data_control_offer_v1 as wlr_offer,
};

enum Offer {
    Ext(ext_offer::ExtDataControlOfferV1),
    Wlr(wlr_offer::ZwlrDataControlOfferV1),
}

impl Offer {
    fn id(&self) -> ObjectId {
        match self {
            Self::Ext(offer) => offer.id(),
            Self::Wlr(offer) => offer.id(),
        }
    }
    fn receive(&self, mime: String, writer: BorrowedFd<'_>) {
        match self {
            Self::Ext(offer) => offer.receive(mime, writer),
            Self::Wlr(offer) => offer.receive(mime, writer),
        }
    }
}

#[derive(Default)]
struct State {
    types: HashMap<ObjectId, Vec<String>>,
    selection: Option<Offer>,
    revision: usize,
    finished: bool,
}

impl State {
    fn verify(&self, revision: usize) -> io::Result<()> {
        if self.finished || self.revision != revision {
            Err(changed())
        } else {
            Ok(())
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: wayland_client::protocol::wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
wayland_client::delegate_noop!(State: ignore WlSeat);
wayland_client::delegate_noop!(State: ignore ExtManager);
wayland_client::delegate_noop!(State: ignore WlrManager);

// ext-data-control and its wlroots predecessor have the same exchange.
macro_rules! dispatch {
    ($device:ident, $device_ty:ident, $offer:ident, $offer_ty:ident, $variant:ident) => {
        impl Dispatch<$device::$device_ty, ()> for State {
            fn event(
                state: &mut Self, _: &$device::$device_ty, event: $device::Event,
                _: &(), _: &Connection, _: &QueueHandle<Self>,
            ) {
                match event {
                    $device::Event::Selection { id } => {
                        state.selection = id.map(Offer::$variant);
                        state.revision += 1;
                    }
                    $device::Event::Finished => state.finished = true,
                    _ => {}
                }
            }
            wayland_client::event_created_child!(State, $device::$device_ty, [
                $device::EVT_DATA_OFFER_OPCODE => ($offer::$offer_ty, ())
            ]);
        }
        impl Dispatch<$offer::$offer_ty, ()> for State {
            fn event(
                state: &mut Self, offer: &$offer::$offer_ty, event: $offer::Event,
                _: &(), _: &Connection, _: &QueueHandle<Self>,
            ) {
                if let $offer::Event::Offer { mime_type } = event {
                    if state.types.len() >= 8 || mime_type.len() > 255 {
                        state.finished = true;
                        return;
                    }
                    let types = state.types.entry(offer.id()).or_default();
                    if types.len() < 256 {
                        types.push(mime_type);
                    } else {
                        state.finished = true;
                    }
                }
            }
        }
    };
}

dispatch!(
    ext_device,
    ExtDataControlDeviceV1,
    ext_offer,
    ExtDataControlOfferV1,
    Ext
);
dispatch!(
    wlr_device,
    ZwlrDataControlDeviceV1,
    wlr_offer,
    ZwlrDataControlOfferV1,
    Wlr
);

fn read_pipe(mut reader: io::PipeReader, end: Instant) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut buf = [0; 32 * 1024];
    loop {
        let mut status = libc::pollfd {
            fd: reader.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let wait = end.saturating_duration_since(Instant::now()).as_millis() as i32;
        if wait == 0 {
            return Err(expired());
        }
        // SAFETY: one initialized pollfd, whose file descriptor remains
        // open through this call. The pipe has no competing reader.
        match unsafe { libc::poll(&mut status, 1, wait) } {
            -1 => return Err(io::Error::last_os_error()),
            0 => return Err(expired()),
            _ => {}
        }
        let n = reader.read(&mut buf)?;
        if n == 0 {
            return Ok(bytes);
        }
        append(&mut bytes, &buf[..n])?;
    }
}

pub(super) fn offer(pick: super::Pick) -> io::Result<Option<Reader>> {
    let connection = Connection::connect_to_env().map_err(io::Error::other)?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&connection).map_err(io::Error::other)?;
    let handle = queue.handle();
    // Do not choose a different user's selection on a multi-seat display.
    if globals
        .contents()
        .with_list(|list| list.iter().filter(|g| g.interface == "wl_seat").count())
        != 1
    {
        return Ok(None);
    }
    let seat = globals
        .bind::<WlSeat, _, _>(&handle, 1..=1, ())
        .map_err(io::Error::other)?;
    if let Ok(manager) = globals.bind::<ExtManager, _, _>(&handle, 1..=1, ()) {
        manager.get_data_device(&seat, &handle, ());
    } else if let Ok(manager) = globals.bind::<WlrManager, _, _>(&handle, 1..=1, ()) {
        manager.get_data_device(&seat, &handle, ());
    } else {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "The compositor does not offer clipboard data control.",
        ));
    }
    let mut state = State::default();
    queue.roundtrip(&mut state).map_err(io::Error::other)?;
    let Some(selection) = state.selection.take().filter(|_| !state.finished) else {
        return Ok(None);
    };
    let Some(mimes) = state.types.remove(&selection.id()) else {
        return Ok(None);
    };
    let Some(index) = pick(&mimes) else {
        return Ok(None);
    };
    let mime = mimes[index].clone();
    let revision = state.revision;
    Ok(Some(Box::new(move || {
        queue.roundtrip(&mut state).map_err(io::Error::other)?;
        state.verify(revision)?;
        let (reader, writer) = io::pipe()?;
        selection.receive(mime, writer.as_fd());
        queue.flush().map_err(io::Error::other)?;
        drop(writer);
        let bytes = read_pipe(reader, Instant::now() + TRANSFER_TIMEOUT)?;
        queue.roundtrip(&mut state).map_err(io::Error::other)?;
        state.verify(revision)?;
        Ok(bytes)
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changing_the_selection_or_retiring_the_device_invalidates_an_offer() {
        let mut state = State::default();
        assert!(state.verify(0).is_ok());
        state.revision += 1;
        assert!(state.verify(0).is_err());
        state.finished = true;
        assert!(state.verify(1).is_err());
    }

    #[test]
    fn a_stalled_or_finished_wayland_pipe_cannot_wait_forever() -> io::Result<()> {
        use std::io::Write;
        let (reader, mut writer) = io::pipe()?;
        writer.write_all(b"test")?;
        drop(writer);
        assert_eq!(
            read_pipe(reader, Instant::now() + TRANSFER_TIMEOUT)?,
            b"test"
        );
        let (reader, _open) = io::pipe()?;
        assert_eq!(
            read_pipe(reader, Instant::now()).unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        Ok(())
    }
}
