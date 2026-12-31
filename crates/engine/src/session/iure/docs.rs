//! UX-41: minutas y resúmenes que la instancia redacta de una transcripción. Cada uno es un
//! trabajo guardado en el almacén con la etapa a la que llegó: sigue tras un corte de red, una
//! reconexión con la instancia o cerrar la app, y al terminar deja una nota junto a la
//! transcripción.

use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use iuredesk_model::NoteId;
use serde::{Deserialize, Serialize};
use tokio::task::AbortHandle;

use super::{Backend, Msg};
use crate::iure::{self, DocError, DocKind, DocRequest, DocStage, DocStep, IureError, LinkTarget, MinutesDoc};
use crate::lang::{Text, pick};
use crate::session::{Notice, Session};

/// Clave del almacén con los trabajos pendientes.
const DOCS_KEY: &str = "iurefficient:docs";
/// Trabajos a la vez como mucho.
const MAX_JOBS: usize = 20;
/// Un trabajo que no se pudo terminar en este tiempo se abandona.
const MAX_AGE_DAYS: i64 = 7;
/// Espera antes de retomar tras un corte (doble cada vez, con tope).
const RETRY: Duration = Duration::from_secs(15);
const MAX_RETRY: Duration = Duration::from_secs(5 * 60);

/// Cómo va una minuta o un resumen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocState {
    /// La instancia trabaja; sección en curso y total, si ya lo dijo.
    Writing(Option<(u64, u64)>),
    /// Espera a que vuelva la conexión (o la sesión) con la instancia.
    Waiting,
}

/// Un trabajo: lo que hace falta para retomarlo y para guardar su nota.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Job {
    /// Nota de la transcripción.
    note: NoteId,
    kind: DocKind,
    case_id: Option<String>,
    /// Carpeta de la transcripción (ahí va la nota nueva).
    folder: String,
    /// Título de la reunión.
    title: String,
    /// Encabezado de la transcripción (grabación, cita, participantes), si lo tiene.
    header: Option<String>,
    /// F9: instancia que lo redacta.
    instance: Option<String>,
    stage: DocStage,
    created: DateTime<Utc>,
    #[serde(skip)]
    live: Live,
}

/// Lo que solo vale mientras la app está abierta.
#[derive(Clone, Debug, Default)]
struct Live {
    /// Número de la tarea en curso (0 = ninguna): distingue la de ahora de una anterior.
    run: u64,
    abort: Option<AbortHandle>,
    retry_at: Option<Instant>,
    fails: u32,
    progress: Option<(u64, u64)>,
    /// Ya se avisó de que quedó en espera.
    warned: bool,
}

/// Los trabajos de la sesión.
#[derive(Debug, Default)]
pub(super) struct Docs {
    jobs: Vec<Job>,
    last_run: u64,
    loaded: bool,
    /// Espera entre consultas (las pruebas usan otra; `None` = la normal).
    pace: Option<Duration>,
}

impl Docs {
    fn index(&self, run: u64) -> Option<usize> {
        self.jobs.iter().position(|j| run != 0 && j.live.run == run)
    }
}

fn not_a_transcript() -> Text {
    Text::new("This note is not a meeting transcript.", "Esta nota no es la transcripción de una reunión.")
}

impl Session {
    /// Redacta con la instancia la minuta o el resumen de una nota de transcripción (en el
    /// proyecto `case`, o sin proyecto), como los botones de IureTranscribe. Tarda minutos: al
    /// terminar queda como nota nueva en la carpeta de la transcripción y llega un aviso.
    /// F9: lo redacta la instancia del proyecto elegido; sin proyecto, `instance` (`None` = la
    /// principal).
    pub fn iure_write_document(
        &mut self,
        kind: DocKind,
        id: NoteId,
        case: Option<LinkTarget>,
        instance: Option<&str>,
    ) -> Result<(), Text> {
        if case.as_ref().is_some_and(|c| c.kind != iure::TargetKind::Case) {
            return Err(Text::new("It can only go to a project.", "Solo puede ir a un proyecto."));
        }
        if self.iure_doc_state(id, kind).is_some() {
            return Err(match kind {
                DocKind::Minutes => Text::new(
                    "Iurefficient is already writing the minutes of this transcript.",
                    "Iurefficient ya está redactando la minuta de esta transcripción.",
                ),
                DocKind::Summary => Text::new(
                    "Iurefficient is already writing the summary of this transcript.",
                    "Iurefficient ya está redactando el resumen de esta transcripción.",
                ),
            });
        }
        if self.iure.docs.jobs.len() >= MAX_JOBS {
            return Err(Text::new(
                "Iurefficient is already writing many documents. Wait for one to finish.",
                "Iurefficient ya está redactando muchos documentos. Espera a que termine alguno.",
            ));
        }
        let Some(n) = self.store.get_note(id).ok().flatten() else {
            return Err(Text::new("The note no longer exists.", "La nota ya no existe."));
        };
        if crate::transcript::from_markdown(&n.body).is_empty() {
            return Err(not_a_transcript());
        }
        let note_title = crate::session::notes::note_title(&n);
        let title = ["Transcripción — ", "Transcript — "]
            .iter()
            .find_map(|p| note_title.strip_prefix(p))
            .unwrap_or(&note_title)
            .trim()
            .to_string();
        let header = n
            .body
            .split("\n\n")
            .next()
            .filter(|p| p.contains("**Grabación:**") || p.contains("**Recording:**"))
            .map(|p| p.trim().to_string());
        let host = case.as_ref().and_then(|c| c.instance.clone()).or_else(|| instance.map(str::to_string));
        // Sin conexión con esa instancia se dice ahora, no se deja en espera.
        self.iure_backend_of(host.as_deref())?;
        self.iure.docs.jobs.push(Job {
            note: id,
            kind,
            case_id: case.map(|c| c.id),
            folder: self.note_folder(&n),
            title,
            header,
            instance: host.or_else(|| self.iure_instance()),
            stage: DocStage::Upload,
            created: self.now(),
            live: Live::default(),
        });
        self.docs_save();
        self.poll_docs();
        self.notices.push(match kind {
            DocKind::Minutes => Notice::info(
                "Iurefficient is writing the minutes. It takes a few minutes; you'll get a notice.",
                "Iurefficient está redactando la minuta. Tarda unos minutos; te avisaremos.",
            ),
            DocKind::Summary => Notice::info(
                "Iurefficient is writing the summary. It takes a few minutes; you'll get a notice.",
                "Iurefficient está redactando el resumen. Tarda unos minutos; te avisaremos.",
            ),
        });
        Ok(())
    }

    /// Cómo va la minuta o el resumen de esta nota, si se está redactando.
    pub fn iure_doc_state(&self, id: NoteId, kind: DocKind) -> Option<DocState> {
        self.iure
            .docs
            .jobs
            .iter()
            .find(|j| j.note == id && j.kind == kind)
            .map(|j| if j.live.run == 0 { DocState::Waiting } else { DocState::Writing(j.live.progress) })
    }

    /// Deja de esperar la minuta o el resumen (lo que la instancia ya empezó puede quedar en ella).
    pub fn iure_cancel_document(&mut self, id: NoteId, kind: DocKind) {
        let Some(i) = self.iure.docs.jobs.iter().position(|j| j.note == id && j.kind == kind) else { return };
        let j = self.iure.docs.jobs.remove(i);
        if let Some(a) = j.live.abort {
            a.abort();
        }
        self.docs_save();
    }

    /// Pruebas: otra espera entre consultas (y antes de retomar).
    #[doc(hidden)]
    pub fn iure_docs_pace_for_tests(&mut self, pace: Duration) {
        self.iure.docs.pace = Some(pace);
    }

    /// Captura y pruebas: un documento de la nota `id` en el estado `state`, sin red (no avanza).
    #[doc(hidden)]
    pub fn iure_demo_document(&mut self, id: NoteId, kind: DocKind, state: DocState) {
        let far = Instant::now() + Duration::from_secs(24 * 3600);
        let (run, progress) = match state {
            DocState::Writing(p) => (u64::MAX, p),
            DocState::Waiting => (0, None),
        };
        self.iure.docs.jobs.push(Job {
            note: id,
            kind,
            case_id: None,
            folder: String::new(),
            title: String::new(),
            header: None,
            instance: None,
            stage: DocStage::Upload,
            created: self.now(),
            live: Live { run, progress, retry_at: Some(far), ..Live::default() },
        });
    }

    /// Lee los trabajos que quedaron de la vez anterior (una vez por sesión).
    pub(super) fn docs_load(&mut self) {
        if std::mem::replace(&mut self.iure.docs.loaded, true) {
            return;
        }
        let Ok(Some(b)) = self.store.sync_state(DOCS_KEY) else { return };
        let mut jobs: Vec<Job> = serde_json::from_slice(&b).unwrap_or_default();
        jobs.truncate(MAX_JOBS.saturating_sub(self.iure.docs.jobs.len()));
        self.iure.docs.jobs.extend(jobs);
    }

    fn docs_save(&mut self) {
        let jobs = &self.iure.docs.jobs;
        let ok = if jobs.is_empty() {
            self.store.delete_sync_state(DOCS_KEY).is_ok()
        } else {
            serde_json::to_vec(jobs).is_ok_and(|b| self.store.put_sync_state(DOCS_KEY, &b).is_ok())
        };
        if !ok {
            self.notices.push(Notice::error(Text::new(
                "What Iurefficient is writing could not be noted on disk: keep IureDesk open until it finishes.",
                "No se pudo anotar en disco lo que redacta Iurefficient: deja IureDesk abierto hasta que termine.",
            )));
        }
    }

    /// Cuándo hay que retomar el próximo trabajo en espera.
    pub(super) fn docs_deadline(&self) -> Option<Duration> {
        let now = Instant::now();
        self.iure
            .docs
            .jobs
            .iter()
            .filter(|j| j.live.run == 0 && self.iure_backend_of(j.instance.as_deref()).is_ok())
            .map(|j| j.live.retry_at.map_or(Duration::ZERO, |t| t.saturating_duration_since(now)))
            .min()
    }

    /// Arranca o retoma los trabajos cuya instancia está conectada.
    pub(super) fn poll_docs(&mut self) {
        let now = Instant::now();
        let mut i = 0;
        while let Some(j) = self.iure.docs.jobs.get(i) {
            if j.live.run != 0 || j.live.retry_at.is_some_and(|t| t > now) {
                i += 1;
                continue;
            }
            if self.now().signed_duration_since(j.created) > chrono::Duration::days(MAX_AGE_DAYS) {
                self.docs_fail(
                    i,
                    &Text::new(
                        "it could not be finished in a week. Look for it in Iurefficient or ask again.",
                        "no se pudo terminar en una semana. Búscalo en Iurefficient o vuelve a pedirlo.",
                    ),
                );
                continue;
            }
            let Ok(backend) = self.iure_backend_of(j.instance.as_deref()) else {
                i += 1;
                continue;
            };
            let (mut transcript, mut attendees) = (String::new(), Vec::new());
            if !matches!(j.stage, DocStage::Composing { .. })
                && let Some(n) = self.store.get_note(j.note).ok().flatten()
            {
                transcript = crate::transcript::to_plain(&crate::transcript::from_markdown(&n.body));
                attendees = crate::transcript::participants(&n.body);
            }
            let req = DocRequest {
                kind: j.kind,
                case_id: j.case_id.clone(),
                title: j.title.clone(),
                transcript,
                attendees,
                stage: j.stage.clone(),
                poll: self.iure.docs.pace.unwrap_or(iure::MINUTES_POLL),
            };
            self.iure.docs.last_run = self.iure.docs.last_run.wrapping_add(1).max(1);
            let run = self.iure.docs.last_run;
            let abort = self.docs_spawn(run, backend, req);
            if let Some(j) = self.iure.docs.jobs.get_mut(i) {
                j.live.run = run;
                j.live.abort = abort;
                j.live.retry_at = None;
            }
            i += 1;
        }
    }

    fn docs_spawn(&self, run: u64, backend: Backend, req: DocRequest) -> Option<AbortHandle> {
        let (tx, generation, wake) = (self.iure.tx.clone(), self.iure.generation, self.bg.waker());
        let task = self.bg.handle().spawn(async move {
            let result = match backend {
                Backend::Live(s) => {
                    let step = |step| {
                        if tx.send((generation, Msg::DocStep { run, step })).is_ok() {
                            wake();
                        }
                    };
                    iure::write_document(&s, req, step).await
                }
                Backend::Sample => Ok(match req.kind {
                    DocKind::Minutes => iure::sample::minutes(&req.title, &req.attendees),
                    DocKind::Summary => iure::sample::summary(&req.title),
                }),
                Backend::None => Err(DocError::Paused(IureError::Offline(String::new()))),
            };
            if tx.send((generation, Msg::DocDone { run, result })).is_ok() {
                wake();
            }
        });
        Some(task.abort_handle())
    }

    pub(super) fn docs_step(&mut self, run: u64, step: DocStep) {
        let Some(j) = self.iure.docs.index(run).and_then(|i| self.iure.docs.jobs.get_mut(i)) else { return };
        // Hay respuesta: la próxima espera vuelve a empezar corta.
        j.live.fails = 0;
        match step {
            DocStep::Stage(s) => {
                j.stage = s;
                self.docs_save();
            }
            DocStep::Progress(at, of) => j.live.progress = Some((at, of)),
        }
    }

    /// Terminó la tarea `run`. `current` = la conexión con la que empezó sigue siendo la de ahora
    /// (si no, sus errores no dicen nada de la conexión nueva).
    pub(super) fn docs_done(&mut self, run: u64, result: Result<MinutesDoc, DocError>, current: bool) {
        // Una que se canceló.
        let Some(i) = self.iure.docs.index(run) else { return };
        let Some(job) = self.iure.docs.jobs.get(i).cloned() else { return };
        match result {
            Ok(doc) => {
                self.iure.docs.jobs.remove(i);
                if current {
                    self.iure_on_success_at(job.instance.as_deref());
                }
                match self.docs_save_note(&job, &doc) {
                    Ok(()) => {
                        let at = if job.folder.is_empty() { String::new() } else { format!(" ({})", job.folder) };
                        self.notices.push(match job.kind {
                            DocKind::Minutes => Notice::success(
                                format!("Minutes from Iurefficient saved next to the transcript{at}."),
                                format!("Minuta de Iurefficient guardada junto a la transcripción{at}."),
                            ),
                            DocKind::Summary => Notice::success(
                                format!("Summary from Iurefficient saved next to the transcript{at}."),
                                format!("Resumen de Iurefficient guardado junto a la transcripción{at}."),
                            ),
                        });
                    }
                    Err(t) => self.notices.push(Notice::error(t)),
                }
                self.docs_save();
            }
            Err(DocError::Failed(e)) => {
                if current {
                    self.iure_on_error_at(job.instance.as_deref(), &e);
                }
                self.docs_fail(i, &e.text());
            }
            Err(DocError::Paused(e)) => {
                if current {
                    self.iure_on_error_at(job.instance.as_deref(), &e);
                }
                let first = self.iure.docs.pace.unwrap_or(RETRY);
                if let Some(j) = self.iure.docs.jobs.get_mut(i) {
                    let wait = first.saturating_mul(1u32 << j.live.fails.min(5)).min(MAX_RETRY);
                    j.live = Live {
                        retry_at: Some(Instant::now() + wait),
                        fails: j.live.fails.saturating_add(1),
                        warned: j.live.warned || current,
                        progress: j.live.progress,
                        ..Live::default()
                    };
                }
                if current && !job.live.warned {
                    let t = e.text();
                    self.notices.push(match job.kind {
                        DocKind::Minutes => Notice::info(
                            format!("The minutes are on hold and will continue on their own. {}", t.en),
                            format!("La minuta quedó en espera y seguirá sola. {}", t.es),
                        ),
                        DocKind::Summary => Notice::info(
                            format!("The summary is on hold and will continue on its own. {}", t.en),
                            format!("El resumen quedó en espera y seguirá solo. {}", t.es),
                        ),
                    });
                }
            }
        }
    }

    /// Quita el trabajo `i` y dice por qué no salió.
    fn docs_fail(&mut self, i: usize, why: &Text) {
        if i >= self.iure.docs.jobs.len() {
            return;
        }
        let j = self.iure.docs.jobs.remove(i);
        self.docs_save();
        let (en, es) = match j.kind {
            DocKind::Minutes => ("No minutes", "Sin minuta"),
            DocKind::Summary => ("No summary", "Sin resumen"),
        };
        self.notices.push(Notice::error(Text::new(
            format!("{en} («{}»): {}", j.title, why.en),
            format!("{es} («{}»): {}", j.title, why.es),
        )));
    }

    /// Guarda la minuta o el resumen como nota nueva junto a su transcripción, sin cambiar lo que
    /// se ve.
    fn docs_save_note(&mut self, job: &Job, doc: &MinutesDoc) -> Result<(), Text> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(h) = &job.header {
            parts.push(h.clone());
        }
        let mut links = Vec::new();
        if let Some(l) = &doc.link {
            links.push(format!("[{}]({l})", pick("Open in Iurefficient", "Abrir en Iurefficient")));
        }
        if let Some(d) = doc.document_id.as_deref().filter(|d| iure::valid_doc_id(d)) {
            links.push(format!(
                "[{}]({})",
                pick("Turn commitments into tasks", "Convertir compromisos en tareas"),
                iure::commitments_link(d, job.instance.as_deref())
            ));
        }
        if !links.is_empty() {
            parts.push(links.join(" · "));
        }
        match doc.content.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
            Some(c) => parts.push(c.to_string()),
            None => parts.push(format!(
                "_{} {}_",
                pick("The minutes are in Iurefficient as", "La minuta está en Iurefficient como"),
                if doc.file_name.is_empty() { &doc.blueprint } else { &doc.file_name }
            )),
        }
        let body = format!("{}\n", parts.join("\n\n"));
        let name = match job.kind {
            DocKind::Minutes => pick("Minutes (Iurefficient)", "Minuta (Iurefficient)"),
            DocKind::Summary => pick("Summary (Iurefficient)", "Resumen (Iurefficient)"),
        };
        let title = format!("{name} — {}", job.title);
        let (module, focus) = (self.module, self.note_focus());
        let saved = self.new_note_in(&job.folder).is_ok()
            && self.note_focus().is_some_and(|id| self.save_note(id, &title, &body).is_ok());
        self.module = module;
        self.set_note_focus(focus);
        if saved {
            Ok(())
        } else {
            Err(Text::new("The document could not be saved as a note.", "No se pudo guardar el documento como nota."))
        }
    }
}
