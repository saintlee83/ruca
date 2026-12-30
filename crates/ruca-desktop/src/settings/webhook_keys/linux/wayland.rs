use super::*;
use std::{fs::File, io::Write, os::fd::AsRawFd};
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_registry::WlRegistry, wl_seat::WlSeat},
};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1 as ext_device,
    ext_data_control_manager_v1::ExtDataControlManagerV1 as ExtManager,
    ext_data_control_offer_v1 as ext_offer, ext_data_control_source_v1 as ext_source,
};
use wayland_protocols_wlr::data_control::v1::client::{
    zwlr_data_control_device_v1 as wlr_device,
    zwlr_data_control_manager_v1::ZwlrDataControlManagerV1 as WlrManager,
    zwlr_data_control_offer_v1 as wlr_offer, zwlr_data_control_source_v1 as wlr_source,
};

struct State {
    key: Zeroizing<String>,
    until: Instant,
    finished: bool,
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
wayland_client::delegate_noop!(State: ignore ext_offer::ExtDataControlOfferV1);
wayland_client::delegate_noop!(State: ignore wlr_offer::ZwlrDataControlOfferV1);

macro_rules! dispatch {
    ($device:ident,$ty:ident,$offer:ident,$offer_ty:ident,$source:ident,$source_ty:ident) => {
        impl Dispatch<$device::$ty,()> for State {
            fn event(state:&mut Self,_:&$device::$ty,event:$device::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
                match event {
                    $device::Event::Finished=>state.finished=true,
                    $device::Event::DataOffer{id}=>id.destroy(),
                    _=>()
                }
            }
            wayland_client::event_created_child!(State,$device::$ty,[$device::EVT_DATA_OFFER_OPCODE=>($offer::$offer_ty,())]);
        }
        impl Dispatch<$source::$source_ty,()> for State {
            fn event(state:&mut Self,_:&$source::$source_ty,event:$source::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
                match event {
                    $source::Event::Cancelled=>state.finished=true,
                    $source::Event::Send{mime_type,fd} if !state.finished && Instant::now()<state.until=>{
                        let data = match mime_type.as_str() {
                            HINT=>HIDDEN,
                            name if TYPES.contains(&name)=>state.key.as_bytes(),
                            _=>return,
                        };
                        // SAFETY: the compositor supplied this live descriptor.
                        // The selection must still expire if a reader stalls.
                        let writable=unsafe{libc::fcntl(fd.as_raw_fd(),libc::F_SETFL,libc::O_NONBLOCK)};
                        if writable==0 { let _=File::from(fd).write_all(data); }
                    }
                    _=>()
                }
            }
        }
    }
}
dispatch!(
    ext_device,
    ExtDataControlDeviceV1,
    ext_offer,
    ExtDataControlOfferV1,
    ext_source,
    ExtDataControlSourceV1
);
dispatch!(
    wlr_device,
    ZwlrDataControlDeviceV1,
    wlr_offer,
    ZwlrDataControlOfferV1,
    wlr_source,
    ZwlrDataControlSourceV1
);

pub(super) fn publish(key: Zeroizing<String>, ticket: &Ticket) -> io::Result<()> {
    let connection = Connection::connect_to_env().map_err(io::Error::other)?;
    let (globals, mut queue) =
        registry_queue_init::<State>(&connection).map_err(io::Error::other)?;
    let handle = queue.handle();
    if globals
        .contents()
        .with_list(|list| list.iter().filter(|g| g.interface == "wl_seat").count())
        != 1
    {
        return Err(io::Error::other(REFUSED));
    }
    let seat = globals
        .bind::<WlSeat, _, _>(&handle, 1..=1, ())
        .map_err(io::Error::other)?;
    macro_rules! serve {
        ($manager:expr) => {{
            let device = $manager.get_data_device(&seat, &handle, ());
            let source = $manager.create_data_source(&handle, ());
            for mime in TYPES.into_iter().chain([HINT]) {
                source.offer(mime.to_owned());
            }
            ticket.still_wanted()?;
            device.set_selection(Some(&source));
        }};
    }
    if let Ok(manager) = globals.bind::<ExtManager, _, _>(&handle, 1..=1, ()) {
        serve!(manager);
    } else if let Ok(manager) = globals.bind::<WlrManager, _, _>(&handle, 1..=1, ()) {
        serve!(manager);
    } else {
        return Err(io::Error::other(REFUSED));
    }
    queue.flush().map_err(io::Error::other)?;
    let until = ticket.published();
    let mut state = State {
        key,
        until,
        finished: false,
    };
    while !state.finished && !ticket.over(until, Duration::ZERO) {
        queue
            .dispatch_pending(&mut state)
            .map_err(io::Error::other)?;
        if state.finished {
            break;
        }
        queue.flush().map_err(io::Error::other)?;
        let Some(read) = queue.prepare_read() else {
            continue;
        };
        let mut fd = libc::pollfd {
            fd: read.connection_fd().as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the read guard owns the connection descriptor for this poll.
        if unsafe { libc::poll(&mut fd, 1, 50) } > 0 {
            read.read().map_err(io::Error::other)?;
        }
    }
    Ok(())
}
