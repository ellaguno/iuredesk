//! Apps hermanas de la suite Iurefficient (capa L4, sin egui).
//!
//! IureDesk habla con IureEditor, IureTranscribe, IureVoz, IureOCR, IureDav, IureProject e IureFiles
//! **por frontera de proceso**: deep links abiertos por el SO, MCP por stdio (`<app> --mcp`) y el
//! socket de control de IureVoz. Nada se enlaza: si una app no está instalada, la acción devuelve
//! [`Outcome::NotInstalled`] con un texto para invitar a instalarla — nunca un error.
//!
//! - [`suite`]: [`Suite::detect`] (qué apps hay y dónde), [`SisterApp`], [`InstallHint`],
//!   [`Outcome`].
//! - [`mcp_client`]: cliente MCP genérico por stdio (JSON-RPC 2.0, negociación 2025-06-18,
//!   `tools/list`, `tools/call`, tiempos de espera, el proceso hijo muere con el cliente).
//! - [`editor`]: abrir en IureEditor (archivo, texto, documento de Iurefficient).
//! - [`transcribe`]: transcribir una grabación con IureTranscribe y seguir el trabajo.
//! - [`ocr`]: PDF buscable + texto de un adjunto escaneado con IureOCR.
//! - [`voice`]: decir, dictar y preguntar sí/no con IureVoz (socket primero, MCP después).
//! - [`recording`]: grabar una reunión con IureTranscribe sin abrir su ventana (S1.4).
//! - [`project`]: estado de los planes de IureProject para «Hoy» (S1.6).
//! - [`dav`]: unidades de IureDav, «Guardar adjunto en Iurefficient» y adjuntos grandes como
//!   enlace.
//! - [`files`]: los archivos de este equipo ligados en IureFiles a una persona o un caso (S1.39).
//!
//! Todas las llamadas son **bloqueantes** (procesos hijos, sockets): la interfaz las lanza en el
//! runtime de fondo (`spawn_blocking`), nunca en el hilo de dibujo. Ver `docs/integraciones.md`.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable,
    clippy::indexing_slicing
)]

pub mod dav;
pub mod editor;
pub mod error;
pub mod files;
pub mod mcp_client;
pub mod ocr;
pub mod opener;
pub mod project;
pub mod recording;
pub mod suite;
pub mod transcribe;
pub mod voice;

pub use dav::{DavMount, LARGE_ATTACHMENT_BYTES, LinkAdvice, mount_instance, sanitize_file_name};
pub use editor::{EditorOpened, EditorTarget, editor_link};
pub use error::{IntegrationError, Result};
pub use files::{FileCard, FileGroup, FilesQuery, FilesShow, LocalFile, LocalFiles};
pub use mcp_client::{McpClient, McpOptions, ServerInfo, ToolInfo, ToolResult};
pub use ocr::{OcrOptions, OcrResult};
pub use opener::{NullOpener, Opener, SystemOpener};
pub use project::{AddedTask, NewProjectTask, ProjectCase, ProjectOverview, ProjectStatus, ProjectTask};
pub use recording::{Recorded, Recording, RecordingStatus};
pub use suite::{AppStatus, InstallHint, Outcome, SisterApp, Suite, Text};
pub use transcribe::{DocKind, GeneratedDoc, JobState, MeetingMeta, Transcript, TranscriptFile, TranscriptionJob};
