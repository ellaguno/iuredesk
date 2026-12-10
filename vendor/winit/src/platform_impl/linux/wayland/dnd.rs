//! Dropping files onto a window on Wayland.
//!
//! IureDesk backport: winit 0.30 has no drag-and-drop on Wayland (it arrives in 0.31, which egui
//! does not use yet). This implements just the receiving side for files (`text/uri-list`) and
//! reports it with the events the other backends already use: [`WindowEvent::HoveredFile`],
//! [`WindowEvent::HoveredFileCancelled`] and [`WindowEvent::DroppedFile`].
//!
//! The list of files is read as soon as the drag enters the window, so the hover events can name
//! them; the drop then only has to hand over what was read.

use std::ffi::OsString;
use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;

use percent_encoding::percent_decode;
use sctk::compositor::SurfaceData;
use sctk::data_device_manager::data_device::{DataDeviceData, DataDeviceHandler};
use sctk::data_device_manager::data_offer::{DataOfferHandler, DragOffer};
use sctk::data_device_manager::data_source::DataSourceHandler;
use sctk::data_device_manager::{DataDeviceManagerState, WritePipe};
use sctk::reexports::calloop::PostAction;
use sctk::reexports::client::protocol::wl_data_device::WlDataDevice;
use sctk::reexports::client::protocol::wl_data_device_manager::DndAction;
use sctk::reexports::client::protocol::wl_data_source::WlDataSource;
use sctk::reexports::client::protocol::wl_surface::WlSurface;
use sctk::reexports::client::{Connection, Proxy, QueueHandle};
use tracing::warn;

use crate::event::WindowEvent;
use crate::platform_impl::wayland::state::WinitState;
use crate::platform_impl::wayland::{self, WindowId};

/// The only type we take: a list of `file://` URIs, one per line (RFC 2483).
const URI_LIST: &str = "text/uri-list";

/// The list comes from another program: bound what we are willing to read and report.
const MAX_LIST_BYTES: usize = 1 << 20;
const MAX_FILES: usize = 1000;

/// Drag-and-drop state of the connection.
pub struct DndState {
    pub manager: DataDeviceManagerState,
    /// The drag currently over one of our windows, if it carries files.
    current: Option<Drag>,
    /// Distinguishes the drag a pipe belongs to from a later one.
    generation: u64,
}

struct Drag {
    generation: u64,
    window_id: WindowId,
    offer: DragOffer,
    /// What was read so far.
    buf: Vec<u8>,
    /// The files, once the whole list was read.
    paths: Option<Vec<PathBuf>>,
    /// The user released the button before the list was fully read.
    dropped: bool,
}

impl DndState {
    pub fn new(manager: DataDeviceManagerState) -> Self {
        Self { manager, current: None, generation: 0 }
    }
}

impl WinitState {
    /// The list of files was read to its end (or failed): report the hover, or the drop if it
    /// already happened.
    fn dnd_list_ready(&mut self, generation: u64) {
        let Some(dnd) = self.dnd.as_mut() else { return };
        let Some(drag) = dnd.current.as_mut().filter(|d| d.generation == generation) else {
            return;
        };
        let paths = parse_uri_list(&drag.buf);
        drag.buf = Vec::new();
        let window_id = drag.window_id;
        if drag.dropped {
            if let Some(drag) = dnd.current.take() {
                finish(&drag.offer);
            }
            for path in paths {
                self.events_sink.push_window_event(WindowEvent::DroppedFile(path), window_id);
            }
        } else {
            for path in &paths {
                self.events_sink.push_window_event(WindowEvent::HoveredFile(path.clone()), window_id);
            }
            drag.paths = Some(paths);
        }
    }
}

/// Tells the source we are done and releases the offer.
fn finish(offer: &DragOffer) {
    offer.finish();
    offer.destroy();
}

impl DataDeviceHandler for WinitState {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        data_device: &WlDataDevice,
        _x: f64,
        _y: f64,
        surface: &WlSurface,
    ) {
        let Some(offer) = data_device.data::<DataDeviceData>().and_then(|d| d.drag_offer()) else {
            return;
        };
        // The drag may be over the client-side frame: report it on its window.
        let parent = match surface.data::<SurfaceData>() {
            Some(data) => data.parent_surface().unwrap_or(surface),
            None => surface,
        };
        let window_id = wayland::make_wid(parent);
        let known = self.windows.get_mut().contains_key(&window_id);
        let has_files = offer.with_mime_types(|types| types.iter().any(|t| t == URI_LIST));
        if !known || !has_files {
            // Not for us: the compositor shows the "can't drop here" cursor.
            offer.accept_mime_type(offer.serial, None);
            return;
        }
        offer.accept_mime_type(offer.serial, Some(URI_LIST.to_owned()));
        offer.set_actions(DndAction::Copy, DndAction::Copy);

        let pipe = match offer.receive(URI_LIST.to_owned()) {
            Ok(pipe) => pipe,
            Err(err) => {
                warn!("Could not read the dragged files: {err}");
                return;
            },
        };
        let Some(dnd) = self.dnd.as_mut() else { return };
        dnd.generation = dnd.generation.wrapping_add(1);
        let generation = dnd.generation;
        dnd.current = Some(Drag {
            generation,
            window_id,
            offer,
            buf: Vec::new(),
            paths: None,
            dropped: false,
        });

        // One read per wakeup: the source is level-triggered, so this never blocks.
        let inserted = self.loop_handle.insert_source(pipe, move |_, file, state: &mut WinitState| {
            let mut chunk = [0u8; 4096];
            let read = {
                let mut file: &std::fs::File = file;
                file.read(&mut chunk)
            };
            let mut done = true;
            match read {
                Ok(n) if n > 0 => {
                    let drag = state
                        .dnd
                        .as_mut()
                        .and_then(|d| d.current.as_mut())
                        .filter(|d| d.generation == generation);
                    if let Some(drag) = drag {
                        if drag.buf.len().saturating_add(n) <= MAX_LIST_BYTES {
                            drag.buf.extend_from_slice(chunk.get(..n).unwrap_or(&[]));
                            done = false;
                        } else {
                            warn!("The list of dragged files is too long, ignoring the rest");
                        }
                    }
                },
                Ok(_) => {},
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => done = false,
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => done = false,
                Err(err) => warn!("Could not read the dragged files: {err}"),
            }
            if done {
                state.dnd_list_ready(generation);
                PostAction::Remove
            } else {
                PostAction::Continue
            }
        });
        if let Err(err) = inserted {
            warn!("Could not watch the dragged files: {err}");
            if let Some(dnd) = self.dnd.as_mut() {
                dnd.current = None;
            }
        }
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        let Some(dnd) = self.dnd.as_mut() else { return };
        // After a drop the compositor also sends `leave`: that drag is still ours to finish.
        if dnd.current.as_ref().is_some_and(|d| !d.dropped) {
            if let Some(drag) = dnd.current.take() {
                self.events_sink.push_window_event(WindowEvent::HoveredFileCancelled, drag.window_id);
            }
        }
    }

    fn motion(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataDevice,
        _x: f64,
        _y: f64,
    ) {
    }

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        let Some(dnd) = self.dnd.as_mut() else { return };
        let Some(drag) = dnd.current.as_mut() else { return };
        match drag.paths.take() {
            Some(paths) => {
                let window_id = drag.window_id;
                if let Some(drag) = dnd.current.take() {
                    finish(&drag.offer);
                }
                for path in paths {
                    self.events_sink.push_window_event(WindowEvent::DroppedFile(path), window_id);
                }
            },
            // Still reading: `dnd_list_ready` reports the drop.
            None => drag.dropped = true,
        }
    }
}

impl DataOfferHandler for WinitState {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        offer: &mut DragOffer,
        _actions: DndAction,
    ) {
        // Only for the drag we took: files are attached or opened, never moved.
        let ours = self.dnd.as_ref().and_then(|d| d.current.as_ref()).is_some_and(|d| {
            d.offer.inner().id() == offer.inner().id()
        });
        if ours {
            offer.set_actions(DndAction::Copy, DndAction::Copy);
        }
    }

    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
}

/// We never start a drag or own the selection; these exist because the data device delegate
/// dispatches the source too.
impl DataSourceHandler for WinitState {
    fn accept_mime(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataSource,
        _: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataSource,
        _: String,
        _: WritePipe,
    ) {
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}

sctk::delegate_data_device!(WinitState);

/// The local files of a `text/uri-list`: `file:///path`, `file://localhost/path` and `file:/path`,
/// percent-decoded. Comments, other schemes and other hosts are skipped.
fn parse_uri_list(data: &[u8]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in data.split(|b| *b == b'\n') {
        if paths.len() >= MAX_FILES {
            break;
        }
        let line = line.trim_ascii();
        if line.is_empty() || line.first() == Some(&b'#') {
            continue;
        }
        let Some(rest) = line.strip_prefix(b"file:") else { continue };
        let path = match rest.strip_prefix(b"//") {
            Some(with_host) => {
                let Some(slash) = with_host.iter().position(|b| *b == b'/') else { continue };
                let (host, path) = with_host.split_at(slash);
                if !(host.is_empty() || host.eq_ignore_ascii_case(b"localhost")) {
                    continue;
                }
                path
            },
            None => rest,
        };
        if path.first() != Some(&b'/') {
            continue;
        }
        let decoded: Vec<u8> = percent_decode(path).collect();
        if decoded.contains(&0) {
            continue;
        }
        paths.push(PathBuf::from(OsString::from_vec(decoded)));
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_local_files_only() {
        let list = b"# from a file manager\r\nfile:///home/ana/Informe%20final.pdf\r\n\
            file://localhost/tmp/a.txt\r\nfile:/tmp/b.txt\r\nhttps://example.com/c.txt\r\n\
            file://otro-equipo/tmp/d.txt\r\nfile:///tmp/%C3%B1and%C3%BA.png\nfile:///tmp/x%00y\n\r\n";
        assert_eq!(parse_uri_list(list), vec![
            PathBuf::from("/home/ana/Informe final.pdf"),
            PathBuf::from("/tmp/a.txt"),
            PathBuf::from("/tmp/b.txt"),
            PathBuf::from("/tmp/ñandú.png"),
        ]);
    }

    #[test]
    fn the_number_of_files_is_bounded() {
        let list = "file:///tmp/a\n".repeat(MAX_FILES + 50);
        assert_eq!(parse_uri_list(list.as_bytes()).len(), MAX_FILES);
        assert!(parse_uri_list(b"").is_empty());
        assert!(parse_uri_list(b"file://\nfile:\nfile:relative\n").is_empty());
    }
}
