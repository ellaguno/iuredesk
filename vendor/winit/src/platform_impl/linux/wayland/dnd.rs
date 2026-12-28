//! Dropping files onto a window on Wayland.
//!
//! IureDesk backport: winit 0.30 has no drag-and-drop on Wayland (it arrives in 0.31, which egui
//! does not use yet). The drag is received by our copy of `smithay-clipboard` (its `dnd` module
//! explains why it can't be done here); this reports it with the events the other backends
//! already use: [`WindowEvent::HoveredFile`], [`WindowEvent::HoveredFileCancelled`] and
//! [`WindowEvent::DroppedFile`].

use sctk::reexports::calloop::channel::{self, Event as ChannelEvent};
use sctk::reexports::calloop::LoopHandle;
use smithay_clipboard::dnd::{listen, DndEvent};
use tracing::warn;

use crate::event::WindowEvent;
use crate::platform_impl::wayland::state::WinitState;
use crate::platform_impl::wayland::WindowId;

/// Starts turning the files dragged onto our windows into window events.
pub fn start(loop_handle: &LoopHandle<'static, WinitState>) {
    let (sender, receiver) = channel::channel();
    let inserted = loop_handle.insert_source(receiver, |event, _, state: &mut WinitState| {
        if let ChannelEvent::Msg(event) = event {
            state.dnd_event(event);
        }
    });
    match inserted {
        // Fails only when the event loop is gone.
        Ok(_) => listen(move |event| drop(sender.send(event))),
        Err(err) => warn!("Files can't be dropped on the windows: {err}"),
    }
}

impl WinitState {
    fn dnd_event(&mut self, event: DndEvent) {
        let (surface, events): (usize, Vec<WindowEvent>) = match event {
            DndEvent::Hover { surface, paths } => {
                (surface, paths.into_iter().map(WindowEvent::HoveredFile).collect())
            },
            DndEvent::Leave { surface } => (surface, vec![WindowEvent::HoveredFileCancelled]),
            DndEvent::Drop { surface, paths } => {
                (surface, paths.into_iter().map(WindowEvent::DroppedFile).collect())
            },
        };
        // The window may be gone by now, or the surface be its client-side frame.
        let window_id = WindowId(surface as u64);
        if !self.windows.get_mut().contains_key(&window_id) {
            return;
        }
        for event in events {
            self.events_sink.push_window_event(event, window_id);
            self.dispatched_events = true;
        }
    }
}
