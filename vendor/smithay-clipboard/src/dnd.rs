//! Receiving files dropped on the application's windows.
//!
//! IureDesk patch. The compositor announces a drag on the client's `wl_data_device`, and some
//! (GNOME's Mutter) pick just one when the client has several. Every clipboard needs its own
//! device, so a separate one for drags would compete with them and mostly lose: the clipboard has
//! to receive the drag itself. It reads the list of files (`text/uri-list`) and hands it to
//! whoever called [`listen`] (our copy of winit), which turns it into window events.
//!
//! The list is read as soon as the drag enters the window, so the hover can name the files; the
//! drop then only has to hand over what was read.

use std::ffi::OsString;
use std::io::Read;
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use percent_encoding::percent_decode;
use sctk::data_device_manager::data_device::DataDeviceData;
use sctk::data_device_manager::data_offer::DragOffer;
use sctk::reexports::calloop::PostAction;
use sctk::reexports::client::Proxy;
use sctk::reexports::client::protocol::wl_data_device::WlDataDevice;
use sctk::reexports::client::protocol::wl_data_device_manager::DndAction;
use sctk::reexports::client::protocol::wl_surface::WlSurface;

use crate::state::State;

/// The only type we take: a list of `file://` URIs, one per line (RFC 2483).
const URI_LIST: &str = "text/uri-list";

/// The list comes from another program: bound what we are willing to read and report.
const MAX_LIST_BYTES: usize = 1 << 20;
const MAX_FILES: usize = 1000;

/// What happened with the files dragged over a window. `surface` is the address of its
/// `wl_surface` proxy (the display connection is shared, so it is the same for everyone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DndEvent {
    /// Files are being dragged over the window.
    Hover { surface: usize, paths: Vec<PathBuf> },
    /// The drag left the window without dropping.
    Leave { surface: usize },
    /// The files were dropped on the window.
    Drop { surface: usize, paths: Vec<PathBuf> },
}

type Listener = Box<dyn Fn(DndEvent) + Send>;

static LISTENER: Mutex<Option<Listener>> = Mutex::new(None);

/// Who gets the files dragged onto the windows; replaces the previous listener. It is called from
/// the clipboard threads. Without a listener drags are not accepted.
pub fn listen(listener: impl Fn(DndEvent) + Send + 'static) {
    *LISTENER.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(listener));
}

fn has_listener() -> bool {
    LISTENER.lock().unwrap_or_else(PoisonError::into_inner).is_some()
}

fn send(event: DndEvent) {
    if let Some(listener) = LISTENER.lock().unwrap_or_else(PoisonError::into_inner).as_ref() {
        listener(event);
    }
}

/// Other compositors announce the drag on every device of the client: only the first clipboard to
/// see it takes it, or each file would be dropped once per window.
static TAKEN: AtomicBool = AtomicBool::new(false);

/// The right to handle the current drag, given back when dropped.
struct Claim;

impl Claim {
    fn take() -> Option<Self> {
        TAKEN
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self)
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        TAKEN.store(false, Ordering::Release);
    }
}

/// Drag-and-drop state of one clipboard.
#[derive(Default)]
pub struct DndState {
    /// The drag currently over one of our windows, if it carries files.
    current: Option<Drag>,
    /// Distinguishes the drag a pipe belongs to from a later one.
    generation: u64,
}

struct Drag {
    generation: u64,
    surface: usize,
    offer: DragOffer,
    /// What was read so far.
    buf: Vec<u8>,
    /// The files, once the whole list was read.
    paths: Option<Vec<PathBuf>>,
    /// The user released the button before the list was fully read.
    dropped: bool,
    _claim: Claim,
}

impl Drag {
    /// Hands over the files, tells the source we are done and releases the offer.
    fn finish(self, paths: Vec<PathBuf>) {
        self.offer.finish();
        self.offer.destroy();
        send(DndEvent::Drop { surface: self.surface, paths });
    }
}

impl State {
    pub(crate) fn dnd_enter(&mut self, data_device: &WlDataDevice, surface: &WlSurface) {
        // An unfinished drag can't go on once another one enters.
        self.dnd.current = None;
        let Some(offer) = data_device.data::<DataDeviceData>().and_then(|d| d.drag_offer()) else {
            return;
        };
        if !has_listener() || !offer.with_mime_types(|types| types.iter().any(|t| t == URI_LIST)) {
            // Not for us: the compositor shows the "can't drop here" cursor.
            offer.accept_mime_type(offer.serial, None);
            return;
        }
        let Some(claim) = Claim::take() else { return };
        offer.accept_mime_type(offer.serial, Some(URI_LIST.to_owned()));
        offer.set_actions(DndAction::Copy, DndAction::Copy);
        let Ok(pipe) = offer.receive(URI_LIST.to_owned()) else { return };

        self.dnd.generation = self.dnd.generation.wrapping_add(1);
        let generation = self.dnd.generation;
        self.dnd.current = Some(Drag {
            generation,
            surface: surface.id().as_ptr() as usize,
            offer,
            buf: Vec::new(),
            paths: None,
            dropped: false,
            _claim: claim,
        });

        // One read per wakeup: the source is level-triggered, so this never blocks.
        let inserted = self.loop_handle.insert_source(pipe, move |_, file, state: &mut State| {
            let mut chunk = [0u8; 4096];
            let read = {
                let mut file: &std::fs::File = file;
                file.read(&mut chunk)
            };
            let mut done = true;
            match read {
                Ok(n) if n > 0 => {
                    let drag = state.dnd.current.as_mut().filter(|d| d.generation == generation);
                    if let Some(drag) = drag {
                        if drag.buf.len().saturating_add(n) <= MAX_LIST_BYTES {
                            drag.buf.extend_from_slice(chunk.get(..n).unwrap_or(&[]));
                            done = false;
                        }
                    }
                },
                Err(err) => {
                    done = !matches!(
                        err.kind(),
                        std::io::ErrorKind::Interrupted | std::io::ErrorKind::WouldBlock
                    );
                },
                Ok(_) => {},
            }
            if done {
                state.dnd_list_ready(generation);
                PostAction::Remove
            } else {
                PostAction::Continue
            }
        });
        if inserted.is_err() {
            self.dnd.current = None;
        }
    }

    /// The list of files was read to its end (or failed): report the hover, or the drop if it
    /// already happened.
    fn dnd_list_ready(&mut self, generation: u64) {
        let Some(mut drag) = self.dnd.current.take_if(|d| d.generation == generation) else {
            return;
        };
        let paths = parse_uri_list(&std::mem::take(&mut drag.buf));
        if drag.dropped {
            drag.finish(paths);
        } else {
            send(DndEvent::Hover { surface: drag.surface, paths: paths.clone() });
            drag.paths = Some(paths);
            self.dnd.current = Some(drag);
        }
    }

    pub(crate) fn dnd_leave(&mut self) {
        // After a drop the compositor also sends `leave`: that drag is still ours to finish.
        if let Some(drag) = self.dnd.current.take_if(|d| !d.dropped) {
            send(DndEvent::Leave { surface: drag.surface });
        }
    }

    pub(crate) fn dnd_drop(&mut self) {
        let Some(mut drag) = self.dnd.current.take() else { return };
        match drag.paths.take() {
            Some(paths) => drag.finish(paths),
            // Still reading: `dnd_list_ready` reports the drop.
            None => {
                drag.dropped = true;
                self.dnd.current = Some(drag);
            },
        }
    }

    pub(crate) fn dnd_source_actions(&self, offer: &DragOffer) {
        // Only for the drag we took: files are attached or opened, never moved.
        if self.dnd.current.as_ref().is_some_and(|d| d.offer.inner().id() == offer.inner().id()) {
            offer.set_actions(DndAction::Copy, DndAction::Copy);
        }
    }
}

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
    fn only_one_clipboard_takes_a_drag() {
        let claim = Claim::take();
        assert!(claim.is_some());
        assert!(Claim::take().is_none());
        drop(claim);
        assert!(Claim::take().is_some());
    }

    #[test]
    fn the_number_of_files_is_bounded() {
        let list = "file:///tmp/a\n".repeat(MAX_FILES + 50);
        assert_eq!(parse_uri_list(list.as_bytes()).len(), MAX_FILES);
        assert!(parse_uri_list(b"").is_empty());
        assert!(parse_uri_list(b"file://\nfile:\nfile:relative\n").is_empty());
    }
}
