//! F9.8: dos instancias de Iurefficient falsas a la vez (HTTP en tokio, cada una en su puerto).
//! Comprueba que vínculos, agenda, tareas, avisos y acciones van a la instancia correcta aunque
//! las dos usen los mismos ids, y que la caída de una no afecta a la otra.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use iuredesk_accounts::Error as AccError;
use iuredesk_accounts::iurefficient::SharedVault;
use iuredesk_engine::iure::{self, IureStatus, LinkOptions, LinkTarget, TargetKind};
use iuredesk_engine::{IureSetup, Session, SessionConfig};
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
}

impl Fake {
    fn new(tag: &'static str) -> Arc<Fake> {
        Arc::new(Fake { tag, down: AtomicBool::new(false), log: Mutex::new(Vec::new()) })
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
        "/api/search" => {
            (200, r#"{"results":{"cases":[],"clients":[],"documents":[],"tasks":[],"plugins":[]}}"#.into())
        }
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
    LinkTarget { kind: TargetKind::Ticket, id: "t1".into(), label: "Portal".into(), detail: None }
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
