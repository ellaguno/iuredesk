//! F9.8: dos instancias de Iurefficient falsas a la vez (HTTP en tokio, cada una en su puerto).
//! Comprueba que vínculos, agenda, tareas, avisos y acciones van a la instancia correcta aunque
//! las dos usen los mismos ids, y que la caída de una no afecta a la otra.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use iuredesk_accounts::Error as AccError;
use iuredesk_accounts::iurefficient::SharedVault;
use iuredesk_engine::CommitmentsState;
use iuredesk_engine::iure::{self, DocKind, IureStatus, LinkOptions, LinkTarget, TargetKind};
use iuredesk_engine::{DocState, IureSetup, Session, SessionConfig};
use iuredesk_model::{MessageId, TaskStatus};
use iuredesk_store::{Store, sample};
use iurefficient_connect::Account;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 21, 15, 0, 0).unwrap()
}

struct Vault;

impl SharedVault for Vault {
    fn read(&self, _: &Account) -> Result<Option<String>, AccError> {
        Ok(Some(r#"{"cookies":["refresh_token_cookie=r1","csrf_refresh_token=c1"]}"#.into()))
    }
    fn write(&self, _: &Account, _: &str) -> Result<(), AccError> {
        Ok(())
    }
}

/// Una instancia falsa. `tag` distingue lo que devuelve («A», «B»); los ids son los mismos en
/// las dos a propósito (aviso `n1`, tarea `k5`, ticket `t1`).
struct Fake {
    tag: &'static str,
    /// Caída: acepta la conexión y la cierra sin responder.
    down: AtomicBool,
    log: Mutex<Vec<String>>,
    /// La composición sigue en curso (sección 2 de 5) mientras valga `true`.
    composing: AtomicBool,
    /// Consultas del estado de la composición que fallan (502) antes de responder.
    hiccups: AtomicU32,
}

impl Fake {
    fn new(tag: &'static str) -> Arc<Fake> {
        Arc::new(Fake {
            tag,
            down: AtomicBool::new(false),
            log: Mutex::new(Vec::new()),
            composing: AtomicBool::new(false),
            hiccups: AtomicU32::new(0),
        })
    }

    /// Primeras líneas de las peticiones recibidas que empiezan por `method` y contienen `path`.
    fn hits(&self, method: &str, path: &str) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r.starts_with(method) && r.lines().next().is_some_and(|l| l.contains(path)))
            .cloned()
            .collect()
    }
}

fn param(req: &str, name: &str) -> String {
    let line = req.lines().next().unwrap_or("");
    let q = line.split_whitespace().nth(1).and_then(|p| p.split_once('?')).map(|x| x.1).unwrap_or("");
    q.split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{name}=")))
        .unwrap_or("")
        .replace("%40", "@")
        .replace("%2B", "+")
        .replace("%2F", "/")
}

fn route(f: &Fake, req: &str) -> (u16, String) {
    let tag = f.tag;
    let first = req.lines().next().unwrap_or("").to_string();
    let path = first.split_whitespace().nth(1).unwrap_or("").split('?').next().unwrap_or("").to_string();
    let post = first.starts_with("POST");
    let put = first.starts_with("PUT");
    match path.as_str() {
        "/api/auth/refresh" => (200, "{}".into()),
        "/api/auth/me" => (200, format!(r#"{{"user":{{"id":7,"email":"laura@{tag}.mx","name":"Laura {tag}"}}}}"#)),
        "/api/plugins/crm/leads" => {
            let who = param(req, "search");
            let body = if who.contains('@') {
                format!(
                    r#"{{"total":1,"items":[{{"id":"l1","name":"Persona {tag}","email":"{who}","organization_name":"Org {tag}","status":"active"}}]}}"#
                )
            } else {
                r#"{"total":0,"items":[]}"#.to_string()
            };
            (200, body)
        }
        // El proyecto «Venta de Iurefficient» solo existe en B.
        "/api/search" if tag == "B" && param(req, "q").to_lowercase().contains("venta") => (
            200,
            r#"{"results":{"cases":[{"id":"c9","case_number":"77/2026","title":"Venta de Iurefficient"}],"clients":[],"documents":[],"tasks":[],"plugins":[]}}"#.into(),
        ),
        "/api/search" => {
            (200, r#"{"results":{"cases":[],"clients":[],"documents":[],"tasks":[],"plugins":[]}}"#.into())
        }
        // Documentos y minuta: `d-<tag>` es lo subido y `m-<tag>` la minuta redactada.
        "/api/documents" if post => (
            201,
            format!(r#"{{"document":{{"id":"d-{tag}","title":"Subido","file_name":"subido.txt","document_type":"other"}}}}"#),
        ),
        p if p == format!("/api/documents/d-{tag}/ai-options") => (
            200,
            r#"{"can_generate":true,"is_transcript":true,"blueprints":[{"id":"bp1","name":"Minuta","genre":"minuta","suggested":true}]}"#.into(),
        ),
        "/api/blueprints/bp1/compose" if post => (200, format!(r#"{{"task_id":"job-{tag}"}}"#)),
        "/api/chat/global/chat" if post => {
            (200, format!(r#"{{"assistant_message":{{"content":"Resumen redactado en {tag}"}}}}"#))
        }
        p if p == format!("/api/blueprints/compose-status/job-{tag}") => {
            if f.hiccups.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
                return (502, "<html>Bad gateway</html>".into());
            }
            if f.composing.load(Ordering::SeqCst) {
                return (200, r#"{"state":"PROGRESS","current":2,"total":5}"#.into());
            }
            (200, format!(r#"{{"state":"SUCCESS","document_id":"m-{tag}","link":"/documents/m-{tag}"}}"#))
        }
        p if p == format!("/api/documents/m-{tag}") => {
            (200, format!(r#"{{"document":{{"id":"m-{tag}","title":"Minuta","file_name":"minuta.md"}}}}"#))
        }
        p if p == format!("/api/documents/m-{tag}/download") => (200, format!("# Minuta redactada en {tag}")),
        p if p == format!("/api/documents/m-{tag}/commitments") => {
            (200, r#"{"commitments":[{"title":"Enviar la propuesta"}],"case_id":"c9"}"#.into())
        }
        p if p == format!("/api/documents/m-{tag}/commitments/apply") && post => (200, r#"{"created":1}"#.into()),
        "/api/plugins/tickets" => (
            200,
            format!(
                r#"{{"tickets":[{{"id":"t1","ticket_number":"TK-{tag}","title":"Portal","status":"open","priority":"low"}}],"pagination":{{"total":1}}}}"#
            ),
        ),
        "/api/plugins/crm/opportunities" => (200, r#"{"items":[]}"#.into()),
        "/api/plugins/crm/activities" => (200, r#"{"items":[]}"#.into()),
        "/api/plugins/tickets/t1/comments" => {
            (201, r#"{"comment":{"id":"k1","content":"x","is_internal":true}}"#.into())
        }
        "/api/notifications" => (
            200,
            format!(
                r#"{{"notifications":[{{"id":"n1","type":"deadline","title":"Plazo {tag}","is_read":false,"created_at":"2026-10-21T10:00:00Z"}}],"unread_count":1}}"#
            ),
        ),
        "/api/notifications/n1/read" if put => (200, "{}".into()),
        "/api/calendar-events" => (
            200,
            format!(
                r#"{{"events":[{{"id":"e1","title":"Audiencia {tag}","start_datetime":"2026-10-22T16:00:00Z","end_datetime":"2026-10-22T17:00:00Z","event_type":"court"}}],"total":1}}"#
            ),
        ),
        "/api/system-settings/terminology" => (200, r#"{"terminology":{}}"#.into()),
        "/api/tasks" if post => (201, format!(r#"{{"task":{{"id":"k9","title":"Nueva {tag}","status":"pending"}}}}"#)),
        "/api/tasks" => (
            200,
            format!(
                r#"{{"tasks":[{{"id":"k5","title":"Escrito {tag}","status":"pending","due_date":"2026-10-23"}}],"pagination":{{"total":1}}}}"#
            ),
        ),
        "/api/tasks/k5" if put => {
            (200, format!(r#"{{"task":{{"id":"k5","title":"Escrito {tag}","status":"completed"}}}}"#))
        }
        _ => (404, r#"{"error":"no existe"}"#.into()),
    }
}

async fn serve(f: Arc<Fake>) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { return };
            let f = Arc::clone(&f);
            tokio::spawn(async move {
                if f.down.load(Ordering::SeqCst) {
                    return;
                }
                let mut buf = Vec::new();
                let mut chunk = vec![0u8; 16_384];
                loop {
                    let Ok(n) = sock.read(&mut chunk).await else { return };
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    let text = String::from_utf8_lossy(&buf).to_string();
                    if let Some(h) = text.find("\r\n\r\n") {
                        let len = text
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().to_string())
                            })
                            .and_then(|v| v.parse::<usize>().ok())
                            .unwrap_or(0);
                        if buf.len() >= h + 4 + len {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                f.log.lock().unwrap().push(req.clone());
                let (status, body) = route(&f, &req);
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                sock.write_all(resp.as_bytes()).await.ok();
                sock.shutdown().await.ok();
            });
        }
    });
    port
}

fn session(dir: &std::path::Path) -> Session {
    let store = Store::open(dir).unwrap();
    sample::populate(&store, sample::DEFAULT_SEED, now()).unwrap();
    let mut cfg = SessionConfig::offline(Arc::new(store));
    cfg.now = Some(now());
    Session::new(cfg).unwrap()
}

fn wait(s: &mut Session, what: &str, mut ok: impl FnMut(&mut Session) -> bool) {
    let start = Instant::now();
    loop {
        s.poll();
        if ok(s) {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "no llegó: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Espera el aviso que contiene `part` y devuelve su texto.
fn notice(s: &mut Session, part: &str) -> String {
    let start = Instant::now();
    loop {
        for e in s.poll() {
            if let iuredesk_engine::Event::Notice(n) = e
                && n.text.es.contains(part)
            {
                return n.text.es;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(20), "no llegó el aviso: {part}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn some_message(s: &mut Session) -> MessageId {
    let rows: Vec<_> = s.rows().iter().map(|r| r.id).take(200).collect();
    rows.into_iter().find(|id| s.envelope(*id).is_some_and(|e| e.message_id.is_some() && !e.from.is_empty())).unwrap()
}

fn ready(s: &Session, host: &str) -> bool {
    s.iure_instances().iter().any(|(h, st)| h == host && st.is_ready())
}

/// Las dos instancias conectadas: `a` es la principal y `b` la otra. Devuelve sus hosts.
fn start_both(s: &mut Session, a: u16, b: u16) -> (String, String) {
    let acc = |p: u16| Account::new(&format!("http://127.0.0.1:{p}"), "laura@despacho.mx").unwrap();
    let (ha, hb) = (acc(a).host(), acc(b).host());
    s.iure_start(IureSetup::Several { accounts: vec![acc(a), acc(b)], vault: Arc::new(Vault) });
    wait(s, "las dos listas", |s| ready(s, &ha) && ready(s, &hb));
    (ha, hb)
}

fn ticket() -> LinkTarget {
    LinkTarget { kind: TargetKind::Ticket, id: "t1".into(), label: "Portal".into(), detail: None, instance: None }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_instance_gets_its_own_traffic() {
    let (fa, fb) = (Fake::new("A"), Fake::new("B"));
    let (pa, pb) = (serve(Arc::clone(&fa)).await, serve(Arc::clone(&fb)).await);
    let dir = tempfile::tempdir().unwrap();
    tokio::task::block_in_place(|| {
        let mut s = session(dir.path());
        let (ha, hb) = start_both(&mut s, pa, pb);
        assert_eq!(
            s.iure_instance_list().iter().map(|i| i.host.as_str()).collect::<Vec<_>>(),
            [ha.as_str(), hb.as_str()]
        );

        // Avisos: los de las dos juntos, cada uno con su instancia, aunque compartan id.
        wait(&mut s, "avisos de las dos", |s| s.iure_feed().unread >= 2);
        let from_b = s.iure_feed().items.iter().find(|i| i.title == "Plazo B").cloned().unwrap();
        assert_eq!(from_b.instance.as_deref(), Some(hb.as_str()));
        // Marcar leído el `n1` de cada una va a la que lo trajo (primero el de la principal).
        s.iure_mark_read(false, "n1");
        wait(&mut s, "leído en A", |_| fa.hits("PUT", "/api/notifications/n1/read").len() == 1);
        assert!(fb.hits("PUT", "/api/notifications/n1/read").is_empty(), "el de A no se marca en B");
        s.iure_mark_read(false, "n1");
        wait(&mut s, "leído en B", |_| fb.hits("PUT", "/api/notifications/n1/read").len() == 1);
        assert_eq!(fa.hits("PUT", "/api/notifications/n1/read").len(), 1);
        assert_eq!(s.iure_feed().unread, 0);

        // Agenda: cada instancia en su calendario, con solo lo suyo.
        let cal_of = |s: &Session, host: &str| {
            s.calendars().iter().find(|c| c.remote_path == iure::calendar_path(host)).map(|c| c.id)
        };
        wait(&mut s, "dos calendarios", |s| cal_of(s, &ha).is_some() && cal_of(s, &hb).is_some());
        let (from, to) = (now() - chrono::Duration::days(1), now() + chrono::Duration::days(3));
        for (host, title) in [(&ha, "Audiencia A"), (&hb, "Audiencia B")] {
            let cal = cal_of(&s, host).unwrap();
            wait(&mut s, title, |s| !s.store().events_between(&[cal], from, to).unwrap().is_empty());
            let evs = s.store().events_between(&[cal], from, to).unwrap();
            assert_eq!(evs.iter().map(|e| e.summary.as_str()).collect::<Vec<_>>(), [title], "{host}");
        }

        // Tareas: la misma `k5` en las dos, cada una en su lista; terminar la de B va solo a B.
        let list_of = |s: &Session, host: &str| {
            s.task_lists().iter().find(|l| l.remote_path == iure::tasks_path(host)).map(|l| l.id)
        };
        wait(&mut s, "dos listas de tareas", |s| {
            [&ha, &hb].iter().all(|h| list_of(s, h).is_some_and(|l| !s.tasks(l).is_empty()))
        });
        let tb = s.tasks(list_of(&s, &hb).unwrap()).into_iter().next().unwrap();
        assert_eq!(tb.summary, "Escrito B");
        assert_eq!(s.tasks(list_of(&s, &ha).unwrap()).first().map(|t| t.summary.clone()).as_deref(), Some("Escrito A"));
        s.set_task_status(tb.id, TaskStatus::Completed).unwrap();
        wait(&mut s, "tarea terminada en B", |_| !fb.hits("PUT", "/api/tasks/k5").is_empty());
        assert!(fa.hits("PUT", "/api/tasks/k5").is_empty(), "la k5 de A no se toca");

        // Panel del mensaje en B: contexto, vínculo y tarea nueva van a B.
        let id = some_message(&mut s);
        s.iure_choose_instance(id, Some(&hb));
        assert_eq!(s.iure_panel(id).instance.as_deref(), Some(hb.as_str()));
        wait(&mut s, "contexto de B", |s| {
            s.iure_panel(id).context.is_some_and(|c| c.people.first().is_some_and(|p| p.name == "Persona B"))
        });
        s.iure_link(id, ticket(), LinkOptions::default()).unwrap();
        wait(&mut s, "vínculo en B", |s| !s.iure_busy() && !fb.hits("POST", "/tickets/t1/comments").is_empty());
        assert!(fa.hits("POST", "/tickets/t1/comments").is_empty(), "el vínculo no va a A");
        let links = s.iure_panel(id).links;
        assert!(links.iter().any(|l| l.id == "t1" && l.instance.as_deref() == Some(hb.as_str())), "{links:?}");
        s.iure_create_task(id, iuredesk_engine::iure::TaskForm { title: "Llamar".into(), ..Default::default() })
            .unwrap();
        wait(&mut s, "tarea creada en B", |s| !s.iure_busy() && !fb.hits("POST", "/api/tasks").is_empty());
        assert!(fa.hits("POST", "/api/tasks").is_empty(), "la tarea nueva no va a A");

        // De vuelta a la principal: su vínculo de B no se ve allí.
        s.iure_choose_instance(id, None);
        assert!(s.iure_panel(id).links.iter().all(|l| l.instance.as_deref() != Some(hb.as_str())));
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn one_instance_down_leaves_the_other_working() {
    let (fa, fb) = (Fake::new("A"), Fake::new("B"));
    let (pa, pb) = (serve(Arc::clone(&fa)).await, serve(Arc::clone(&fb)).await);
    let dir = tempfile::tempdir().unwrap();
    tokio::task::block_in_place(|| {
        let mut s = session(dir.path());
        let (ha, hb) = start_both(&mut s, pa, pb);
        let id = some_message(&mut s);

        // Cae la principal: su panel lo dice y pasa a «sin conexión»…
        fa.down.store(true, Ordering::SeqCst);
        wait(&mut s, "A sin conexión", |s| {
            let _ = s.iure_panel(id);
            matches!(s.iure_status(), IureStatus::Offline { .. })
        });
        // …pero B sigue lista y su vínculo sale.
        assert!(ready(&s, &hb), "B no se entera de la caída de A");
        s.iure_choose_instance(id, Some(&hb));
        s.iure_link(id, ticket(), LinkOptions::default()).unwrap();
        wait(&mut s, "vínculo en B", |s| !s.iure_busy() && !fb.hits("POST", "/tickets/t1/comments").is_empty());
        assert!(ready(&s, &hb));
        assert!(fa.hits("POST", "/tickets/t1/comments").is_empty());

        // Vuelve A y cae B: el panel de A se recupera y B no lo arrastra.
        fa.down.store(false, Ordering::SeqCst);
        fb.down.store(true, Ordering::SeqCst);
        s.iure_choose_instance(id, None);
        s.iure_retry();
        wait(&mut s, "A de vuelta", |s| ready(s, &ha));
        s.iure_link(id, ticket(), LinkOptions::default()).unwrap();
        wait(&mut s, "vínculo en A", |s| !s.iure_busy() && !fa.hits("POST", "/tickets/t1/comments").is_empty());
        assert!(s.iure_status().is_ready(), "la caída de B no cambia el estado de la principal");
    });
}

/// Una nota de transcripción (frases con su hora) y su id.
fn transcript_note(s: &mut Session, title: &str) -> iuredesk_model::NoteId {
    s.new_note().unwrap();
    let id = s.note_focus().unwrap();
    let segs = iuredesk_engine::transcript::parse_timestamped("[00:00:03] Ana: Empecemos.\n[00:01:23] Luis: Va.\n");
    let body = format!("**Participantes:** Ana, Luis\n\n{}\n", iuredesk_engine::transcript::to_markdown(&segs));
    s.save_note(id, &format!("Transcripción — {title}"), &body).unwrap();
    id
}

fn writing(s: &Session, note: iuredesk_model::NoteId) -> bool {
    s.iure_doc_state(note, DocKind::Minutes).is_some()
}

fn note_titled(s: &Session, title: &str) -> Vec<iuredesk_model::Note> {
    s.notes_matching("").into_iter().filter(|n| n.title == title).collect()
}

/// Una instancia que compone, con una minuta pedida y ya en su sección 2 de 5.
fn start_minutes(s: &mut Session, title: &str) -> iuredesk_model::NoteId {
    s.iure_docs_pace_for_tests(Duration::from_millis(20));
    let note = transcript_note(s, title);
    s.iure_write_document(DocKind::Minutes, note, None, None).unwrap();
    wait(s, "sección 2 de 5", |s| s.iure_doc_state(note, DocKind::Minutes) == Some(DocState::Writing(Some((2, 5)))));
    note
}

const POSTED: &str = "/api/documents HTTP";

/// Fallo del dueño (2026-12-30: «me parece que este proceso se detuvo»): una consulta fallida
/// cancelaba la espera y una reconexión a media redacción tiraba el resultado y dejaba el
/// indicador girando para siempre.
#[tokio::test(flavor = "multi_thread")]
async fn minutes_survive_failed_polls_and_a_reconnection() {
    let (fa, fb) = (Fake::new("A"), Fake::new("B"));
    let (pa, pb) = (serve(Arc::clone(&fa)).await, serve(Arc::clone(&fb)).await);
    let dir = tempfile::tempdir().unwrap();
    tokio::task::block_in_place(|| {
        let mut s = session(dir.path());
        start_both(&mut s, pa, pb);
        fa.composing.store(true, Ordering::SeqCst);
        let note = start_minutes(&mut s, "Junta");
        // El servidor falla unas veces y después la app se vuelve a conectar.
        fa.hiccups.store(3, Ordering::SeqCst);
        wait(&mut s, "tres fallos", |_| fa.hiccups.load(Ordering::SeqCst) == 0);
        assert!(writing(&s, note), "un fallo pasajero no la cancela");
        start_both(&mut s, pa, pb);
        fa.composing.store(false, Ordering::SeqCst);
        wait(&mut s, "la minuta", |s| !writing(s, note));
        let m = note_titled(&s, "Minuta (Iurefficient) — Junta");
        assert_eq!(m.len(), 1);
        assert!(m[0].body.contains("# Minuta redactada en A"), "{}", m[0].body);
        assert_eq!(fa.hits("POST", POSTED).len(), 1, "la transcripción se sube una vez");
        assert_eq!(fa.hits("POST", "/api/blueprints/bp1/compose").len(), 1, "y la minuta se pide una vez");
        assert!(s.iure_status().is_ready());
    });
}

/// Un corte largo la deja en espera (no la pierde) y sigue sola al volver la red.
#[tokio::test(flavor = "multi_thread")]
async fn minutes_wait_for_the_network_to_come_back() {
    let (fa, fb) = (Fake::new("A"), Fake::new("B"));
    let (pa, pb) = (serve(Arc::clone(&fa)).await, serve(Arc::clone(&fb)).await);
    let dir = tempfile::tempdir().unwrap();
    tokio::task::block_in_place(|| {
        let mut s = session(dir.path());
        start_both(&mut s, pa, pb);
        fa.composing.store(true, Ordering::SeqCst);
        let note = start_minutes(&mut s, "Junta");
        fa.down.store(true, Ordering::SeqCst);
        notice(&mut s, "La minuta quedó en espera y seguirá sola");
        assert!(writing(&s, note));
        fa.composing.store(false, Ordering::SeqCst);
        fa.down.store(false, Ordering::SeqCst);
        wait(&mut s, "la minuta", |s| !writing(s, note));
        assert_eq!(note_titled(&s, "Minuta (Iurefficient) — Junta").len(), 1);
        assert_eq!(fa.hits("POST", "/api/blueprints/bp1/compose").len(), 1);
    });
}

/// Cerrar IureDesk a media redacción: al abrirlo otra vez sigue donde iba y la minuta llega.
#[tokio::test(flavor = "multi_thread")]
async fn minutes_continue_after_closing_the_app() {
    let (fa, fb) = (Fake::new("A"), Fake::new("B"));
    let (pa, pb) = (serve(Arc::clone(&fa)).await, serve(Arc::clone(&fb)).await);
    let dir = tempfile::tempdir().unwrap();
    tokio::task::block_in_place(|| {
        fa.composing.store(true, Ordering::SeqCst);
        let note = {
            let mut s = session(dir.path());
            start_both(&mut s, pa, pb);
            start_minutes(&mut s, "Junta")
        };
        fa.composing.store(false, Ordering::SeqCst);
        let mut cfg = SessionConfig::offline(Arc::new(Store::open(dir.path()).unwrap()));
        cfg.now = Some(now());
        let mut s = Session::new(cfg).unwrap();
        s.iure_docs_pace_for_tests(Duration::from_millis(20));
        start_both(&mut s, pa, pb);
        wait(&mut s, "la minuta", |s| !writing(s, note));
        assert_eq!(note_titled(&s, "Minuta (Iurefficient) — Junta").len(), 1);
        assert_eq!(fa.hits("POST", POSTED).len(), 1, "no se vuelve a subir");
        assert_eq!(fa.hits("POST", "/api/blueprints/bp1/compose").len(), 1, "ni a pedir");
    });
}

/// El resumen va por el chat de la instancia, con la transcripción como documento; dejar de
/// esperar una minuta no deja nota ni la retoma.
#[tokio::test(flavor = "multi_thread")]
async fn summary_uses_the_chat_and_minutes_can_be_cancelled() {
    let (fa, fb) = (Fake::new("A"), Fake::new("B"));
    let (pa, pb) = (serve(Arc::clone(&fa)).await, serve(Arc::clone(&fb)).await);
    let dir = tempfile::tempdir().unwrap();
    tokio::task::block_in_place(|| {
        let mut s = session(dir.path());
        let (_, hb) = start_both(&mut s, pa, pb);
        fa.composing.store(true, Ordering::SeqCst);
        let note = start_minutes(&mut s, "Junta");
        assert!(s.iure_write_document(DocKind::Minutes, note, None, None).is_err(), "ya se está redactando");
        // El resumen se puede pedir mientras tanto, a otra instancia.
        s.iure_write_document(DocKind::Summary, note, None, Some(&hb)).unwrap();
        wait(&mut s, "el resumen", |s| s.iure_doc_state(note, DocKind::Summary).is_none());
        let r = note_titled(&s, "Resumen (Iurefficient) — Junta");
        assert_eq!(r.len(), 1);
        assert!(r[0].body.contains("Resumen redactado en B"), "{}", r[0].body);
        let chat = fb.hits("POST", "/api/chat/global/chat");
        assert!(chat.len() == 1 && chat[0].contains("d-B") && chat[0].contains("system_prompt"), "{chat:?}");
        assert!(fa.hits("POST", "/api/chat").is_empty());

        s.iure_cancel_document(note, DocKind::Minutes);
        fa.composing.store(false, Ordering::SeqCst);
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            s.poll();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!writing(&s, note) && note_titled(&s, "Minuta (Iurefficient) — Junta").is_empty());
    });
}

/// Fallo del dueño (2026-12-21), con tres instancias: al subir una transcripción o pedir su
/// minuta, el buscador solo encontraba proyectos de la principal y todo iba a ella. Un proyecto
/// que solo existe en la segunda instancia se encuentra, dice de cuál es, y la nota, la minuta y
/// las tareas de sus compromisos llegan a esa instancia y no a la principal.
#[tokio::test(flavor = "multi_thread")]
async fn a_project_of_the_second_instance_is_found_and_gets_the_upload_and_the_minutes() {
    let (fa, fb) = (Fake::new("A"), Fake::new("B"));
    let (pa, pb) = (serve(Arc::clone(&fa)).await, serve(Arc::clone(&fb)).await);
    let dir = tempfile::tempdir().unwrap();
    tokio::task::block_in_place(|| {
        let mut s = session(dir.path());
        let (ha, hb) = start_both(&mut s, pa, pb);

        // Lo de antes: el panel (la principal) no lo encuentra.
        s.iure_search_targets("venta");
        wait(&mut s, "búsqueda en la principal", |s| !s.iure_targets().2);
        assert!(s.iure_targets().1.iter().all(|t| t.kind != TargetKind::Case), "A no tiene ese proyecto");

        // En todas las conectadas: aparece, y dice que es de B.
        s.iure_search_targets_all("venta");
        wait(&mut s, "búsqueda en las dos", |s| !s.iure_targets().2);
        assert!(!fa.hits("GET", "/api/search").is_empty() && !fb.hits("GET", "/api/search").is_empty());
        let found = s.iure_targets().1.to_vec();
        let project = found.iter().find(|t| t.kind == TargetKind::Case).cloned().expect("el proyecto de B");
        assert_eq!(project.label, "77/2026 · Venta de Iurefficient");
        assert_eq!(project.instance.as_deref(), Some(hb.as_str()));
        // Los tickets `t1` de las dos se distinguen por su instancia, la principal primero.
        let tickets: Vec<_> = found.iter().filter(|t| t.kind == TargetKind::Ticket).collect();
        assert_eq!(
            tickets.iter().map(|t| t.instance.as_deref()).collect::<Vec<_>>(),
            [Some(ha.as_str()), Some(hb.as_str())]
        );
        assert_eq!(s.iure_instance_name(Some(&hb)).as_deref(), Some(hb.as_str()), "sin alias, el host");

        // Subir la nota: va a B, al proyecto elegido.
        let note = transcript_note(&mut s, "Junta de ventas");
        s.iure_upload_note(note, project.clone()).unwrap();
        let said = notice(&mut s, "Nota subida a");
        assert!(said.contains("77/2026 · Venta de Iurefficient") && said.contains(&hb), "{said}");
        assert_eq!(fb.hits("POST", "/api/documents HTTP").len(), 1);
        assert!(fb.hits("POST", "/api/documents HTTP")[0].contains("c9"), "con el proyecto de B");
        assert!(fa.hits("POST", "/api/documents HTTP").is_empty(), "la nota no va a la principal");

        // La minuta: una en el proyecto de B y otra sin proyecto pidiéndola a B.
        let other = transcript_note(&mut s, "Junta sin proyecto");
        s.iure_write_document(DocKind::Minutes, note, Some(project.clone()), None).unwrap();
        s.iure_write_document(DocKind::Minutes, other, None, Some(&hb)).unwrap();
        wait(&mut s, "las dos minutas", |s| !writing(s, note) && !writing(s, other));
        assert_eq!(fb.hits("POST", "/api/blueprints/bp1/compose").len(), 2);
        assert!(fb.hits("POST", "/api/blueprints/bp1/compose").iter().any(|r| r.contains("c9")));
        assert!(fa.hits("POST", "/api/blueprints").is_empty() && fa.hits("POST", "/api/documents HTTP").is_empty());
        let minutes = s
            .notes_matching("")
            .into_iter()
            .find(|n| n.title == "Minuta (Iurefficient) — Junta de ventas")
            .expect("la minuta como nota");
        assert!(minutes.body.contains("# Minuta redactada en B"), "{}", minutes.body);
        assert!(
            minutes.body.contains(&format!("(http://{hb}/documents/m-B)")) || minutes.body.contains("/documents/m-B")
        );

        // Sus compromisos: el enlace recuerda la instancia; se leen y se aplican en B.
        let (doc, instance) = iure::commitments_ref_in(&minutes.body).expect("el enlace de compromisos");
        assert_eq!((doc.as_str(), instance.as_deref()), ("m-B", Some(hb.as_str())));
        s.iure_load_commitments(&doc, instance.as_deref()).unwrap();
        assert_eq!(s.iure_commitments_instance(), Some(hb.as_str()));
        wait(
            &mut s,
            "compromisos de B",
            |s| matches!(s.iure_commitments(), Some((_, CommitmentsState::Ready { case_id: Some(c), .. })) if c == "c9"),
        );
        let Some((_, CommitmentsState::Ready { items, case_id })) = s.iure_commitments().map(|(d, st)| (d, st.clone()))
        else {
            panic!("sin compromisos");
        };
        s.iure_apply_commitments(&doc, items, case_id).unwrap();
        wait(&mut s, "tareas creadas en B", |_| !fb.hits("POST", "/commitments/apply").is_empty());
        assert!(fa.hits("GET", "/commitments").is_empty() && fa.hits("POST", "/commitments").is_empty());
        // El proyecto para las tareas se busca solo en la instancia de la minuta.
        s.iure_search_targets_in("venta", Some(&hb));
        wait(&mut s, "búsqueda solo en B", |s| !s.iure_targets().2);
        assert!(s.iure_targets().1.iter().all(|t| t.instance.as_deref() == Some(hb.as_str())));
        assert!(s.iure_targets().1.iter().any(|t| t.id == "c9"));

        // Un destino de una instancia que no está conectada no se manda a otra.
        let gone = LinkTarget { instance: Some("otra.example.mx".into()), ..project.clone() };
        let err = s.iure_upload_note(note, gone).unwrap_err();
        assert!(err.es.contains("otra.example.mx no está conectada"), "{}", err.es);
        assert_eq!(fb.hits("POST", "/api/documents HTTP").len(), 3, "la nota y las dos transcripciones");
        assert!(s.iure_status().is_ready() && ready(&s, &hb));
    });
}
