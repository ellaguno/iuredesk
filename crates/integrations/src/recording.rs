//! S1.4: grabar una reunión con IureTranscribe sin abrir su ventana.
//!
//! `iuretranscribe --mcp` tiene `start_recording`, `recording_status`, `pause_recording` y
//! `stop_recording`. La grabación vive en ese proceso: [`Recording`] lo mantiene abierto (un
//! [`McpClient`]) desde que empieza hasta que se detiene; si se suelta sin detener, el proceso
//! hijo muere y la grabación queda como esté en disco.
//!
//! Transcripción en vivo (pedido del dueño 2026-12-09): si IureTranscribe tiene activado
//! «transcribir mientras se graba», su `start_recording` responde `live: true` y
//! `recording_status` trae `live` y `livePendingSecs`, igual que cuando se graba en su ventana.
//! Las versiones que graban por MCP sin transcribir en vivo (0.8.6–0.8.8) no mandan esos campos:
//! `live` queda en `false` y todo sigue como antes (se transcribe al detener).

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};

use crate::error::Result;
use crate::mcp_client::McpClient;
use crate::suite::{Outcome, SisterApp, Suite, Text};

/// Tiempo máximo de cada llamada (detener puede tardar: cierra y mezcla las pistas).
const TIMEOUT: Duration = Duration::from_secs(60);

/// Una grabación en curso.
pub struct Recording {
    client: McpClient,
    /// Archivo donde se graba.
    pub path: PathBuf,
    /// Aviso de IureTranscribe al empezar (p. ej., la carpeta de grabaciones no se pudo crear y
    /// se graba en la de respaldo; desde la 0.8.8), en el idioma de IureTranscribe.
    pub warning: Option<String>,
    /// IureTranscribe está transcribiendo mientras graba (según sus ajustes).
    pub live: bool,
}

/// Cómo va la grabación.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RecordingStatus {
    pub active: bool,
    /// Segundos grabados (sin las pausas).
    pub elapsed_secs: f64,
    pub paused: bool,
    /// Nivel del micrófono y del sistema (0–1).
    pub mic_level: f32,
    pub sys_level: f32,
    /// Lo que salió mal sin detener la grabación.
    pub error: Option<String>,
    /// Se está transcribiendo en vivo.
    pub live: bool,
    /// Segundos de audio que la transcripción en vivo lleva de retraso (0 si no hay en vivo).
    pub live_pending_secs: f64,
}

/// Retraso máximo creíble de la transcripción en vivo (un día); lo demás se recorta.
const MAX_LIVE_PENDING_SECS: f64 = 86_400.0;

/// Grabación terminada.
#[derive(Clone, Debug, PartialEq)]
pub struct Recorded {
    pub path: PathBuf,
    pub duration_secs: f64,
    pub warning: Option<String>,
}

fn f64_of(v: &Value, k: &str) -> f64 {
    v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite()).unwrap_or(0.0)
}

impl Suite {
    /// Empieza a grabar con los ajustes de IureTranscribe. La grabación sigue mientras viva el
    /// [`Recording`]. `title` (UX-31): el nombre de la reunión; desde la 0.8.7 el audio se llama así.
    pub fn start_recording(&self, title: &str) -> Result<Outcome<Recording>> {
        let mut client = match self.connect_mcp(SisterApp::Transcribe)? {
            Outcome::Ready(c) => c,
            Outcome::NotInstalled(h) => return Ok(Outcome::NotInstalled(h)),
            Outcome::NotAvailable(t) => return Ok(Outcome::NotAvailable(t)),
        };
        // IureTranscribe 0.8.5 y anteriores no graban por MCP: decirlo así, no «respondió algo
        // inesperado» (el `unknown tool` que devuelven).
        if !client.list_tools()?.iter().any(|t| t.name == "start_recording") {
            let v = client.server().version.chars().take(40).collect::<String>();
            return Ok(Outcome::NotAvailable(Text::new(
                format!(
                    "Your IureTranscribe ({v}) can't record meetings from IureDesk yet. Update IureTranscribe, or record from its own window."
                ),
                format!(
                    "Tu IureTranscribe ({v}) todavía no sabe grabar reuniones desde IureDesk. Actualiza IureTranscribe o graba desde su propia ventana."
                ),
            )));
        }
        let title: String = title.trim().chars().take(300).collect();
        let args = if title.is_empty() { json!({}) } else { json!({ "title": title }) };
        let data = client.call_tool("start_recording", args, Some(TIMEOUT))?.into_ok()?.data().unwrap_or_default();
        let path = data.get("path").and_then(Value::as_str).map(PathBuf::from).unwrap_or_default();
        let warning = data
            .get("warning")
            .and_then(Value::as_str)
            .map(|w| w.trim().chars().take(600).collect::<String>())
            .filter(|w| !w.is_empty());
        let live = data.get("live").and_then(Value::as_bool).unwrap_or(false);
        Ok(Outcome::Ready(Recording { client, path, warning, live }))
    }
}

impl Recording {
    /// Cómo va (acotado: niveles entre 0 y 1).
    pub fn status(&mut self) -> Result<RecordingStatus> {
        let v =
            self.client.call_tool("recording_status", json!({}), Some(TIMEOUT))?.into_ok()?.data().unwrap_or_default();
        let level = |k: &str| (f64_of(&v, k) as f32).clamp(0.0, 1.0);
        Ok(RecordingStatus {
            active: v.get("active").and_then(Value::as_bool).unwrap_or(false),
            elapsed_secs: f64_of(&v, "elapsedSecs").max(0.0),
            paused: v.get("paused").and_then(Value::as_bool).unwrap_or(false),
            mic_level: level("micLevel"),
            sys_level: level("sysLevel"),
            error: v.get("error").and_then(Value::as_str).map(|e| e.chars().take(300).collect()),
            live: v.get("live").and_then(Value::as_bool).unwrap_or(false),
            live_pending_secs: f64_of(&v, "livePendingSecs").clamp(0.0, MAX_LIVE_PENDING_SECS),
        })
    }

    /// Pausa o reanuda.
    pub fn set_paused(&mut self, paused: bool) -> Result<()> {
        self.client.call_tool("pause_recording", json!({ "paused": paused }), Some(TIMEOUT))?.into_ok()?;
        Ok(())
    }

    /// Detiene y guarda; consume la grabación (el proceso se cierra después).
    pub fn stop(mut self) -> Result<Recorded> {
        let v =
            self.client.call_tool("stop_recording", json!({}), Some(TIMEOUT))?.into_ok()?.data().unwrap_or_default();
        Ok(Recorded {
            path: v.get("path").and_then(Value::as_str).map(PathBuf::from).unwrap_or(self.path),
            duration_secs: f64_of(&v, "durationSecs").max(0.0),
            warning: v.get("warning").and_then(Value::as_str).map(|e| e.chars().take(300).collect()),
        })
    }
}
