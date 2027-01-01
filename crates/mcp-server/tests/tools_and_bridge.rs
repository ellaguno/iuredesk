//! Herramientas MCP sobre el buzón de ejemplo y puente IPC con la app abierta.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use chrono::{TimeZone, Utc};
use chrono_tz::Tz;
use iuredesk_mcp::{BridgeClient, BridgeOptions, DeskMcp, ToolContext, ToolError, ToolOutput, dispatch, start_bridge};
use iuredesk_model::{FolderRole, MessageId};
use iuredesk_store::Store;
use serde_json::{Value, json};

fn ctx() -> ToolContext {
    ToolContext { now: Utc.with_ymd_and_hms(2026, 10, 26, 12, 0, 0).unwrap(), spanish: true, zone: Tz::UTC }
}

fn sample(dir: &Path) -> Store {
    let store = Store::open(dir).unwrap();
    iuredesk_store::sample::populate(&store, iuredesk_store::sample::DEFAULT_SEED, ctx().now).unwrap();
    store
}

fn data(out: Result<ToolOutput, ToolError>) -> Value {
    match out {
        Ok(ToolOutput::Data(v)) => v,
        other => panic!("se esperaban datos: {other:?}"),
    }
}

/// P.13: en una zona detrás de UTC, de noche (en UTC ya es mañana), la tarea que vence hoy (solo
/// fecha) no sale vencida; la de ayer, sí. `iuredesk-cli tareas` mostraba «!» en las de hoy.
#[test]
fn mis_tareas_vencida_por_dia_local() {
    use iuredesk_model::{EventTime, Task, TaskList};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let list = store.put_task_list(&TaskList { name: "L".into(), ..TaskList::default() }).unwrap();
    let day = |d| EventTime::Date(chrono::NaiveDate::from_ymd_opt(2026, 12, d).unwrap());
    for (title, d) in [("hoy", 17), ("ayer", 16)] {
        store.put_task(&Task { list, summary: title.into(), due: Some(day(d)), ..Task::default() }).unwrap();
    }
    // 21:00 del 17 en Ciudad de México = 03:00 del 18 en UTC.
    let c = ToolContext {
        now: Utc.with_ymd_and_hms(2026, 12, 18, 3, 0, 0).unwrap(),
        spanish: true,
        zone: "America/Mexico_City".parse().unwrap(),
    };
    let r = data(dispatch(&store, "mis_tareas", &json!({}), &c));
    let overdue = |title: &str| {
        r["tasks"].as_array().unwrap().iter().find(|t| t["title"] == title).map(|t| t["overdue"].clone()).unwrap()
    };
    assert_eq!(overdue("hoy"), json!(false), "{r}");
    assert_eq!(overdue("ayer"), json!(true), "{r}");
}

#[test]
fn herramientas_sobre_el_buzon_de_ejemplo() {
    let dir = tempfile::tempdir().unwrap();
    let store = sample(dir.path());
    let c = ctx();

    // buscar_correo → leer_hilo
    let r = data(dispatch(&store, "buscar_correo", &json!({"query": "Altamira", "limit": 5}), &c));
    let first = &r["results"][0];
    assert!(r["count"].as_u64().unwrap() >= 1, "{r}");
    assert!(first["subject"].as_str().is_some());
    let thread = first["thread_id"].as_u64().unwrap();
    let Ok(ToolOutput::Text(t)) = dispatch(&store, "leer_hilo", &json!({"thread_id": thread}), &c) else {
        panic!("leer_hilo no devolvió texto")
    };
    assert!(t.contains("Asunto/Subject:") && t.contains(first["subject"].as_str().unwrap()));
    let Ok(ToolOutput::Text(small)) = dispatch(&store, "leer_hilo", &json!({"thread_id": thread, "max_chars": 1}), &c)
    else {
        panic!()
    };
    assert!(small.chars().count() < 200 && small.contains("recortado"));
    // Por message_id, con prefijo de texto.
    let mid = first["id"].as_u64().unwrap();
    assert!(dispatch(&store, "leer_hilo", &json!({"message_id": format!("msg:{mid}")}), &c).is_ok());
    assert!(matches!(dispatch(&store, "leer_hilo", &json!({"thread_id": 999_999}), &c), Err(ToolError::Failed(_))));

    // crear_borrador: nuevo
    let ops_before = store.ops_len().unwrap();
    let r = data(dispatch(
        &store,
        "crear_borrador",
        &json!({"to": "Ana <ana@example.com>", "subject": "Propuesta", "body_markdown": "Hola **Ana**,\n\n- uno\n- dos"}),
        &c,
    ));
    assert_eq!(r["sent"], json!(false));
    let id = MessageId(r["draft_id"].as_u64().unwrap());
    let env = store.get_envelope(id).unwrap().unwrap();
    assert!(env.flags.draft && env.flags.seen);
    let folder = store.get_folder(env.folder).unwrap().unwrap();
    assert_eq!(folder.role, FolderRole::Drafts);
    let raw = String::from_utf8_lossy(&store.get_raw(id).unwrap()).into_owned();
    assert!(raw.contains("ana@example.com") && raw.contains("Propuesta"));
    let ops = store.peek_ops(1000).unwrap();
    assert_eq!(store.ops_len().unwrap(), ops_before + 1);
    assert!(ops.iter().any(|o| o.kind == "append_draft"));

    // crear_borrador: respuesta (cabeceras del hilo y cuenta del original)
    let orig = store.get_envelope(MessageId(mid)).unwrap().unwrap();
    let r = data(dispatch(
        &store,
        "crear_borrador",
        &json!({"reply_to_message_id": mid, "body_markdown": "De acuerdo."}),
        &c,
    ));
    let reply = store.get_envelope(MessageId(r["draft_id"].as_u64().unwrap())).unwrap().unwrap();
    assert_eq!(reply.account, orig.account);
    assert!(reply.subject.to_lowercase().starts_with("re"), "{}", reply.subject);
    assert_eq!(reply.in_reply_to.is_some(), orig.message_id.is_some());
    // Destinatario no válido: falla sin guardar nada.
    let n = store.message_count().unwrap();
    let bad = dispatch(&store, "crear_borrador", &json!({"to": "no es correo", "body_markdown": "x"}), &c);
    assert!(matches!(bad, Err(ToolError::Failed(_))));
    assert_eq!(store.message_count().unwrap(), n);

    // agenda de la semana del ejemplo
    let r = data(dispatch(&store, "agenda", &json!({"desde": "2026-10-26", "hasta": "2026-11-02"}), &c));
    assert!(r["count"].as_u64().unwrap() > 0, "{r}");
    assert!(matches!(
        dispatch(&store, "agenda", &json!({"desde": "2026-01-01", "hasta": "2026-12-31"}), &c),
        Err(ToolError::Failed(_))
    ));
    assert!(matches!(dispatch(&store, "agenda", &json!({"desde": "ayer"}), &c), Err(ToolError::Failed(_))));
    assert!(matches!(dispatch(&store, "agenda", &json!({"zona": "Marte/Olympus"}), &c), Err(ToolError::Failed(_))));

    // crear_evento → aparece en la agenda y queda en la cola de pim-sync
    let r = data(dispatch(
        &store,
        "crear_evento",
        &json!({"titulo": "Llamada con Ana", "inicio": "2026-10-28T17:00", "zona": "America/Mexico_City"}),
        &c,
    ));
    assert_eq!(r["start"], json!("2026-10-28T17:00:00-06:00"));
    let ag = data(dispatch(&store, "agenda", &json!({"desde": "2026-10-28", "hasta": "2026-10-29"}), &c));
    assert!(ag["events"].as_array().unwrap().iter().any(|e| e["title"] == "Llamada con Ana"));
    assert!(store.peek_ops(1000).unwrap().iter().any(|o| o.kind == "pim.event.put"));
    let r = data(dispatch(&store, "crear_evento", &json!({"titulo": "Puente", "inicio": "2026-11-02"}), &c));
    assert_eq!(r["all_day"], json!(true));
    assert_eq!(r["end"], json!("2026-11-03"));
    let back = dispatch(
        &store,
        "crear_evento",
        &json!({"titulo": "x", "inicio": "2026-11-02T10:00", "fin": "2026-11-02T09:00"}),
        &c,
    );
    assert!(matches!(back, Err(ToolError::Failed(_))));

    // contactos, notas, tareas
    let someone = store.find_contacts("", 1).unwrap().remove(0).full_name;
    let r = data(dispatch(&store, "buscar_contacto", &json!({"q": someone}), &c));
    assert!(r["count"].as_u64().unwrap() >= 1, "{r}");
    let r = data(dispatch(&store, "crear_nota", &json!({"title": "Ideas", "markdown": "# Ideas\n- a"}), &c));
    let nid = r["note_id"].as_u64().unwrap();
    assert!(store.notes().unwrap().iter().any(|n| n.id.get() == nid && n.body.starts_with("# Ideas")));
    let r = data(dispatch(&store, "mis_tareas", &json!({}), &c));
    let tasks = r["tasks"].as_array().unwrap();
    assert!(!tasks.is_empty());
    assert!(tasks.iter().all(|t| t["status"] != "Completed"));
    let all = data(dispatch(&store, "mis_tareas", &json!({"incluir_terminadas": true, "limit": 200}), &c));
    assert!(all["total"].as_u64() >= r["total"].as_u64());

    // Llamadas mal formadas
    assert!(matches!(dispatch(&store, "borrar_todo", &json!({}), &c), Err(ToolError::Params(_))));
    assert!(matches!(dispatch(&store, "buscar_correo", &json!([1]), &c), Err(ToolError::Params(_))));
    assert!(matches!(dispatch(&store, "buscar_correo", &json!({}), &c), Err(ToolError::Failed(_))));
}

#[test]
fn puente_con_la_app_abierta() {
    let dir = tempfile::tempdir().unwrap();
    let rt = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("store");
    let store = Arc::new(sample(&store_dir));
    let changes = Arc::new(AtomicUsize::new(0));
    let seen = changes.clone();
    let opts = BridgeOptions {
        runtime_dir: Some(rt.path().to_path_buf()),
        on_change: Some(Arc::new(move |_: &str| {
            seen.fetch_add(1, Ordering::SeqCst);
        })),
        context: Some(ctx()),
        ..Default::default()
    };
    let bridge = start_bridge(store.clone(), opts.clone()).unwrap();
    let endpoint = bridge.endpoint_file().to_path_buf();
    assert!(endpoint.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(bridge.endpoint_file()).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "el punto de acceso debe ser privado");
    }
    // Un segundo puente para el mismo almacén no arranca.
    assert!(start_bridge(store.clone(), opts).is_err());

    let mcp = DeskMcp::new(&store_dir).with_runtime_dir(rt.path()).with_context(ctx());
    let args = json!({"query": "Altamira", "limit": 3});
    let via_bridge = mcp.run("buscar_correo", &args).unwrap();
    assert_eq!(via_bridge, dispatch(&store, "buscar_correo", &args, &ctx()).unwrap());
    let ToolOutput::Data(found) = &via_bridge else { panic!("sin datos") };
    let thread = found["results"][0]["thread_id"].clone();
    assert!(matches!(mcp.run("leer_hilo", &json!({"thread_id": thread})), Ok(ToolOutput::Text(_))));
    // Los errores de la herramienta cruzan tal cual.
    assert!(matches!(mcp.run("nada", &json!({})), Err(ToolError::Params(_))));
    assert!(matches!(mcp.run("agenda", &json!({"desde": "x"})), Err(ToolError::Failed(_))));
    // Las escrituras avisan a la interfaz.
    assert_eq!(changes.load(Ordering::SeqCst), 0);
    mcp.run("crear_nota", &json!({"title": "Desde Claude", "markdown": "hola"})).unwrap();
    assert_eq!(changes.load(Ordering::SeqCst), 1);
    assert!(store.notes().unwrap().iter().any(|n| n.title == "Desde Claude"));

    // Sin puente pero con la app aún abierta (almacén bloqueado): error humano, sin colgarse.
    drop(bridge);
    assert!(!endpoint.exists(), "al cerrar se borra el punto de acceso");
    match mcp.run("buscar_correo", &args) {
        Err(ToolError::Failed(m)) => assert!(m.contains("IureDesk está abierto"), "{m}"),
        other => panic!("se esperaba un fallo: {other:?}"),
    }
    // App cerrada: el proceso MCP abre el almacén directamente (y lo suelta).
    drop(store);
    assert!(matches!(mcp.run("buscar_correo", &args), Ok(ToolOutput::Data(_))));
    assert!(matches!(mcp.run("mis_tareas", &json!({})), Ok(ToolOutput::Data(_))));
    // Un punto de acceso huérfano (la app murió sin borrarlo) no impide el acceso directo.
    std::fs::write(&endpoint, json!({"v": 1, "transport": "tcp", "addr": "127.0.0.1:9", "token": "x"}).to_string())
        .unwrap();
    assert!(matches!(mcp.run("buscar_contacto", &json!({"q": "Ana"})), Ok(ToolOutput::Data(_))));
}

#[test]
fn sin_datos_no_crea_el_almacen() {
    let dir = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("no-existe");
    let mcp = DeskMcp::new(&store_dir).with_runtime_dir(dir.path()).with_context(ctx());
    assert!(matches!(mcp.run("mis_tareas", &json!({})), Err(ToolError::Failed(_))));
    assert!(!store_dir.exists());
}

/// R1.2: una segunda instancia pasa sus argumentos a la abierta por el puente (y nada más).
#[test]
fn segunda_instancia_reenvia_argumentos() {
    let dir = tempfile::tempdir().unwrap();
    let rt = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("store");
    let store = Arc::new(Store::open(&store_dir).unwrap());
    let got: Arc<std::sync::Mutex<Vec<Vec<String>>>> = Arc::default();
    let sink = got.clone();
    let opts = BridgeOptions {
        runtime_dir: Some(rt.path().to_path_buf()),
        on_open: Some(Arc::new(move |args: Vec<String>| sink.lock().unwrap().push(args))),
        ..Default::default()
    };
    let bridge = start_bridge(store.clone(), opts).unwrap();
    let client = BridgeClient::discover(&store_dir, Some(rt.path())).expect("punto de acceso");
    let args = vec!["/tmp/factura.eml".to_string(), "mailto:ana@example.com".to_string()];
    client.open(&args).unwrap();
    client.open(&[]).unwrap();
    // Hostil: demasiados y demasiado largos se recortan.
    let many: Vec<String> = (0..500).map(|i| format!("/tmp/{i}.ics")).chain(["x".repeat(20_000)]).collect();
    client.open(&many).unwrap();
    {
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0], args);
        assert!(got[1].is_empty(), "sin argumentos = traer la ventana al frente");
        assert_eq!(got[2].len(), iuredesk_mcp::bridge::MAX_OPEN_ARGS);
    }
    // Con un token falso no entra nada.
    std::fs::write(
        bridge.endpoint_file(),
        std::fs::read_to_string(bridge.endpoint_file()).unwrap().replace("\"token\":\"", "\"token\":\"0"),
    )
    .unwrap();
    let forged = BridgeClient::discover(&store_dir, Some(rt.path())).unwrap();
    assert!(forged.open(&args).is_err());
    assert_eq!(got.lock().unwrap().len(), 3);
    // Sin `on_open`, la app no acepta archivos (y lo dice).
    drop(bridge);
    let bridge =
        start_bridge(store, BridgeOptions { runtime_dir: Some(rt.path().to_path_buf()), ..Default::default() })
            .unwrap();
    let client = BridgeClient::discover(&store_dir, Some(rt.path())).unwrap();
    assert!(matches!(client.open(&args), Err(iuredesk_mcp::bridge::BridgeCallError::Tool(_))));
    drop(bridge);
    // App cerrada: no contesta (el segundo proceso arranca normalmente).
    assert!(BridgeClient::discover(&store_dir, Some(rt.path())).is_none());
}

/// P.12: la CLI ejecuta comandos por id en la app abierta; sin `on_command` la app lo rechaza.
#[test]
fn comandos_por_el_puente() {
    let dir = tempfile::tempdir().unwrap();
    let rt = tempfile::tempdir().unwrap();
    let store_dir = dir.path().join("store");
    let store = Arc::new(Store::open(&store_dir).unwrap());
    let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let sink = seen.clone();
    let opts = BridgeOptions {
        runtime_dir: Some(rt.path().to_path_buf()),
        on_command: Some(Arc::new(move |id: String| {
            sink.lock().unwrap().push(id.clone());
            json!({"status": "ok", "text": format!("hecho: {id}")})
        })),
        ..Default::default()
    };
    let bridge = start_bridge(store.clone(), opts).unwrap();
    let client = BridgeClient::discover(&store_dir, Some(rt.path())).unwrap();
    let v = client.command("contacts.merge_duplicates:yes").unwrap();
    assert_eq!(v["status"], "ok");
    assert_eq!(v["text"], "hecho: contacts.merge_duplicates:yes");
    // Hostil: vacío o enorme no llega a la app.
    assert!(client.command("").is_err());
    assert!(client.command(&"x".repeat(10_000)).is_err());
    assert_eq!(seen.lock().unwrap().len(), 1);
    drop(bridge);
    let bridge =
        start_bridge(store, BridgeOptions { runtime_dir: Some(rt.path().to_path_buf()), ..Default::default() })
            .unwrap();
    let client = BridgeClient::discover(&store_dir, Some(rt.path())).unwrap();
    assert!(matches!(client.command("undo"), Err(iuredesk_mcp::bridge::BridgeCallError::Tool(_))));
    drop(bridge);
}

/// F9.7: `agenda` y `mis_tareas` dicen de qué instancia de Iurefficient viene cada cosa y
/// filtran por `instance`.
#[test]
fn agenda_y_tareas_por_instancia() {
    use iuredesk_store::iure_paths::{calendar_path, tasks_path};
    let dir = tempfile::tempdir().unwrap();
    let store = sample(dir.path());
    let c = ctx();
    let host = "2.ds.iurefficient.com";
    let semana = json!({"desde": "2026-10-26", "hasta": "2026-11-02"});
    let todas = data(dispatch(&store, "agenda", &semana, &c));
    let total = todas["count"].as_u64().unwrap();
    assert!(todas["events"].as_array().unwrap().iter().all(|e| e["instance"].is_null()));
    // Un calendario y una lista pasan a ser de la instancia.
    let first = todas["events"][0]["calendar"].as_str().unwrap().to_string();
    let mut cal = store.calendars().unwrap().into_iter().find(|x| x.name == first).unwrap();
    cal.remote_path = calendar_path(host);
    store.put_calendar(&cal).unwrap();
    let mut list = store.task_lists().unwrap().remove(0);
    list.remote_path = tasks_path(host);
    store.put_task_list(&list).unwrap();

    let solo = data(dispatch(
        &store,
        "agenda",
        &json!({"desde": "2026-10-26", "hasta": "2026-11-02", "instance": "https://2.DS.iurefficient.com/"}),
        &c,
    ));
    let n = solo["count"].as_u64().unwrap();
    assert!(n > 0 && n <= total, "{solo}");
    assert!(
        solo["events"].as_array().unwrap().iter().all(|e| e["instance"] == host && e["calendar"] == first.as_str())
    );
    let otra = data(dispatch(
        &store,
        "agenda",
        &json!({"desde": "2026-10-26", "hasta": "2026-11-02", "instance": "5.ds.iurefficient.com"}),
        &c,
    ));
    assert_eq!(otra["count"], json!(0));

    let t = data(dispatch(&store, "mis_tareas", &json!({"incluir_terminadas": true, "instance": host}), &c));
    let tasks = t["tasks"].as_array().unwrap();
    assert!(!tasks.is_empty() && tasks.iter().all(|x| x["instance"] == host && x["list"] == list.name.as_str()), "{t}");
    let all = data(dispatch(&store, "mis_tareas", &json!({"incluir_terminadas": true}), &c));
    assert!(all["total"].as_u64().unwrap() >= t["total"].as_u64().unwrap());
}

/// S1.38: lo que pide IureFiles. Los anexos se listan por páginas, sin lo que no es un archivo ni lo
/// de otros buzones, y uno sale tal cual por el puente.
#[test]
fn anexos_para_iurefiles() {
    use iuredesk_model::{AccountId, AttachmentMeta, Folder, Mailbox, MessageEnvelope};
    let (dir, rt, out) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let store_dir = dir.path().join("store");
    let store = Arc::new(Store::open(&store_dir).unwrap());
    for n in 1..=2u64 {
        let email = format!("yo{n}@x.mx");
        store
            .put_account_label(&iuredesk_store::AccountLabel { id: AccountId(n), name: email.clone(), email })
            .unwrap();
    }
    let folder = |account, role: FolderRole| {
        let name = role.slug().to_string();
        let f =
            Folder { account: AccountId(account), name: name.clone(), remote_path: name, role, ..Default::default() };
        store.put_folder(&f).unwrap()
    };
    let (inbox, sent) = (folder(1, FolderRole::Inbox), folder(1, FolderRole::Sent));
    let (trash, other) = (folder(1, FolderRole::Trash), folder(2, FolderRole::Inbox));
    let raw = b"From: ana@x.mx\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=M\r\n\r\n--M\r\nContent-Type: text/plain\r\n\r\nhola\r\n--M\r\nContent-Type: image/png; name=\"logo.png\"\r\nContent-ID: <l>\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n--M\r\nContent-Type: application/pdf; name=\"a.pdf\"\r\nContent-Disposition: attachment; filename=\"a.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--M--\r\n";
    let put = |account, folder, raw: &[u8]| {
        let file = |name: &str, mime: &str, cid: Option<&str>| AttachmentMeta {
            filename: name.into(),
            mime_type: mime.into(),
            size: 9,
            content_id: cid.map(Into::into),
            ..Default::default()
        };
        let env = MessageEnvelope {
            account: AccountId(account),
            folder,
            from: vec![Mailbox::new("Ana", "ana@x.mx")],
            subject: "Contrato".into(),
            message_id: Some("m@x".into()),
            date: ctx().now,
            attachments: vec![file("logo.png", "image/png", Some("l")), file("a.pdf", "application/pdf", None)],
            ..Default::default()
        };
        store.put_message(env, raw).unwrap()
    };
    let first = put(1, inbox, raw);
    put(1, sent, raw);
    put(1, trash, raw);
    put(2, other, raw);

    let opts = BridgeOptions { runtime_dir: Some(rt.path().into()), context: Some(ctx()), ..Default::default() };
    let _bridge = start_bridge(store.clone(), opts).unwrap();
    let client = BridgeClient::discover(&store_dir, Some(rt.path())).unwrap();
    assert_eq!(client.op("buzones", &json!({})).unwrap()["buzones"].as_array().unwrap().len(), 2);

    let v = client.op("anexos", &json!({"cuentas": [1]})).unwrap();
    assert_eq!(v["siguiente"], Value::Null);
    let list = v["anexos"].as_array().unwrap();
    assert_eq!(list.len(), 2, "ni el logo, ni la papelera, ni el otro buzón: {v}");
    assert_eq!(
        (&list[0]["nombre"], &list[0]["numero"], &list[0]["enviado"]),
        (&json!("a.pdf"), &json!(1), &json!(false))
    );
    assert_eq!((&list[0]["correo"], &list[0]["id"]), (&json!("ana@x.mx"), &json!("m@x")));
    assert_eq!(list[1]["enviado"], true);
    let v = client.op("anexos", &json!({"cuentas": [1], "despues": first.get()})).unwrap();
    assert_eq!(v["anexos"].as_array().unwrap().len(), 1);
    assert!(client.op("anexos", &json!({})).is_err());

    let to = out.path().join("copia.pdf");
    let ask = |n: u64| json!({"que": "anexo", "mensaje": first.get(), "numero": n, "archivo": to});
    assert!(client.op("exportar", &ask(0)).is_err(), "el logo no es un anexo");
    assert!(client.op("exportar", &ask(9)).is_err());
    client.op("exportar", &ask(1)).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), b"%PDF-1.4\n");
    assert!(client.op("exportar", &ask(1)).is_err(), "no pisa");
}
