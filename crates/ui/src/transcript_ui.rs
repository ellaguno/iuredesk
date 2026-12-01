//! S1.17: escuchar la grabación de una reunión desde su transcripción. Un clic en la hora de una
//! frase (`iuredesk://play?t=83`) la reproduce desde ahí; la barra sobre la nota pausa, sigue o
//! detiene. La ruta del audio sale del encabezado de la nota
//! ([`iuredesk_engine::transcript::audio_path`]).

use std::path::PathBuf;

use egui::{RichText, Ui};
use iuredesk_audio::{Player, State};
use iuredesk_engine::transcript;
use iuredesk_model::NoteId;
use iurefficient_ui::{Icon, icons, pick, theme};

/// El reproductor de las transcripciones (uno para toda la app).
#[derive(Default)]
pub struct TranscriptPlayer {
    player: Player,
    /// Nota y grabación que suenan.
    current: Option<(NoteId, PathBuf)>,
}

impl TranscriptPlayer {
    /// Reproduce la grabación de `note` (cuyo texto es `body`) desde `secs`. Devuelve un aviso si
    /// la nota no dice dónde está el audio o ya no existe.
    pub fn play_at(&mut self, note: NoteId, body: &str, secs: u32) -> Option<iuredesk_engine::Notice> {
        let Some(path) = transcript::audio_path(body) else {
            return Some(iuredesk_engine::Notice::info(
                "This note doesn't say where the recording is.",
                "Esta nota no dice dónde está la grabación.",
            ));
        };
        if !path.is_file() {
            return Some(iuredesk_engine::Notice::error(iuredesk_engine::lang::Text::new(
                format!("The recording is no longer at {}.", path.display()),
                format!("La grabación ya no está en {}.", path.display()),
            )));
        }
        let same = self.current.as_ref().is_some_and(|(n, p)| *n == note && *p == path);
        let st = self.player.status().state;
        if !same || matches!(st, State::Idle | State::Ended | State::Failed(_)) {
            self.player.play(path.clone());
            self.current = Some((note, path));
        }
        self.player.seek(f64::from(secs));
        self.player.set_paused(false);
        None
    }

    /// Barra de la nota `note` si es la que suena: ▶/⏸, posición y detener.
    pub fn bar(&mut self, ui: &mut Ui, note: NoteId) {
        if self.current.as_ref().is_none_or(|(n, _)| *n != note) {
            return;
        }
        let st = self.player.status();
        if st.state == State::Idle {
            return;
        }
        let c = theme::colors(ui);
        ui.horizontal(|ui| {
            let playing = st.state == State::Playing;
            let tip = if playing { pick("Pause", "Pausar") } else { pick("Play", "Reproducir") };
            if crate::today_news::play_button(ui, playing, false, tip).clicked()
                && !matches!(st.state, State::Failed(_))
            {
                if st.state == State::Ended {
                    if let Some((_, p)) = self.current.clone() {
                        self.player.play(p);
                    }
                } else {
                    self.player.toggle_pause();
                }
            }
            if icons::icon_button(ui, Icon::Close, pick("Stop", "Detener"), true).clicked() {
                self.player.stop();
                self.current = None;
            }
            let pos = transcript::clock(st.position.max(0.0) as u32);
            let text = match st.duration {
                Some(d) => format!("{pos} / {}", transcript::clock(d.max(0.0) as u32)),
                None => pos,
            };
            ui.label(RichText::new(text).color(c.text_muted).monospace());
            if let State::Failed(e) = st.state {
                ui.label(RichText::new(e.to_string()).color(c.danger));
            }
            if playing {
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
            }
        });
    }
}
