//! P.12: `iuredesk-cli` sobre el buzón de ejemplo, con la ventana cerrada (directo al almacén) y
//! abierta (por el puente). Nunca toca los datos, las preferencias ni el llavero del usuario.

use std::path::Path;
use std::sync::Arc;

use iuredesk_cli::{EXIT_CONFIRM, EXIT_ERROR, EXIT_OK, EXIT_USAGE, EXIT_WINDOW, Env, Output, run};
use serde_json::{Value, json};

fn env(dir: &Path, stdin: &str) -> Env {
    Env {
        data_dir: dir.to_path_buf(),
        runtime_dir: Some(dir.join("rt")),
        stdin: Box::new(std::io::Cursor::new(stdin.as_bytes().to_vec())),
        keyring: false,
        prefs_path: Some(dir.join("prefs.json")),
        accounts_path: Some(dir.join("accounts.json")),
        cwd: dir.to_path_buf(),
    }
}

fn cli(dir: &Path, args: &[&str]) -> Output {
    cli_in(dir, args, "")
}

fn cli_in(dir: &Path, args: &[&str], stdin: &str) -> Output {
    iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
    run(&args, env(dir, stdin))
}

#[test]
fn queries_and_creation_with_the_window_closed() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let o = cli(d, &["--sample", "buscar", "factura", "-n", "3"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    assert!(o.out.contains("Factura"), "{}", o.out);
    assert!(o.out.contains("hilo "));
    // JSON: lo mismo que el MCP, con el hilo para leerlo.
    let o = cli(d, &["--json", "--sample", "search", "factura", "-n", "1"]);
    let v: Value = serde_json::from_str(&o.out).unwrap();
    let thread = v["results"][0]["thread_id"].as_u64().unwrap();
    let o = cli(d, &["--sample", "leer", &thread.to_string()]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    assert!(o.out.to_lowercase().contains("factura"));
    assert_eq!(cli(d, &["--sample", "agenda", "--desde", "2026-01-01", "--hasta", "2026-01-08"]).code, EXIT_OK);
    assert_eq!(cli(d, &["--sample", "tareas", "--todas"]).code, EXIT_OK);
    // Crear: una nota desde la entrada estándar y un evento; luego se encuentran.
    let o = cli_in(d, &["--sample", "nota", "Desde la terminal", "-"], "# Hola\n\nTexto largo.");
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    assert!(o.out.contains("Desde la terminal"));
    let o = cli(d, &["--sample", "evento", "Llamada CLI", "2026-01-05T10:00", "--lugar", "Sala 3"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    let o = cli(d, &["--json", "--sample", "agenda", "--desde", "2026-01-05", "--hasta", "2026-01-06"]);
    assert!(o.out.contains("Llamada CLI"), "{}", o.out);
    let o = cli(d, &["--sample", "borrador", "--para", "ana@example.com", "--asunto", "Hola", "Te", "escribo"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    // (Los textos de las herramientas van en el idioma del sistema.)
    assert!(o.out.contains("No se envió") || o.out.contains("not sent"), "{}", o.out);
    // Mal usada: código 2 y por qué.
    for bad in [
        &["--sample", "buscar"][..],
        &["--sample", "leer"],
        &["--sample", "buscar", "x", "-n", "muchos"],
        &["--sample", "agenda", "--mañana"],
        &["--sample", "evento", "Solo título"],
        &["--sample", "volar"],
        &["--sample", "comando"],
        &["--sample", "comando", "no.existe"],
    ] {
        let o = cli(d, bad);
        assert_eq!(o.code, EXIT_USAGE, "{bad:?} → {o:?}");
        assert!(o.err.contains("iuredesk-cli --help"), "{o:?}");
    }
    // Sin datos (y sin `--sample`), lo dice sin crear nada.
    let o = cli(d, &["buscar", "x"]);
    assert_eq!(o.code, EXIT_ERROR);
    assert!(o.err.contains("aún no tiene datos") || o.err.contains("no data yet"), "{o:?}");
    assert!(!d.join("store").exists());
}

#[test]
fn commands_with_the_window_closed() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let o = cli(d, &["--sample", "comando", "view.theme.dark"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    // Se guardó en las preferencias de la prueba (nunca en las del usuario).
    let prefs = std::fs::read_to_string(d.join("prefs.json")).unwrap();
    assert!(prefs.contains("dark") || prefs.contains("Dark"), "{prefs}");
    // Lo que solo se usa en la ventana lo dice (código 4).
    let o = cli(d, &["--sample", "comando", "app.palette"]);
    assert_eq!(o.code, EXIT_WINDOW, "{o:?}");
    assert!(o.err.contains("ventana"));
    let o = cli(d, &["--json", "--sample", "comando", "app.palette"]);
    assert_eq!(serde_json::from_str::<Value>(&o.out).unwrap()["status"], "window");
    // `app.sync` (nuevo): el ejemplo no tiene cuentas y lo dice.
    let o = cli(d, &["--sample", "comando", "app.sync"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    assert!(o.out.contains("No hay cuentas"), "{}", o.out);
    // La lista de comandos, filtrada.
    let o = cli(d, &["comandos", "duplicad"]);
    assert!(o.out.contains("contacts.merge_duplicates"), "{}", o.out);
    assert!(!o.out.contains("mail.archive"));
    assert_eq!(cli(d, &["--help"]).code, EXIT_OK);
    assert_eq!(cli(d, &[]).code, EXIT_OK);
}

/// Con la ventana abierta, todo va por su puente: las consultas y los comandos (que ejecuta ella,
/// también los que piden confirmar).
#[test]
fn with_the_window_open_everything_goes_through_it() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let store_dir = d.join("sample");
    let store = Arc::new(iuredesk_store::sample::open_sample(&store_dir).unwrap());
    let got: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let sink = got.clone();
    let opts = iuredesk_mcp::BridgeOptions {
        runtime_dir: Some(d.join("rt")),
        on_command: Some(Arc::new(move |id: String| {
            sink.lock().unwrap().push(id.clone());
            if id == "contacts.merge_duplicates" {
                json!({"status": "confirm", "text": "¿Fusionar 2 grupos?", "confirm": "contacts.merge_duplicates:yes"})
            } else {
                json!({"status": "ok", "text": "Se fusionaron 2 grupos"})
            }
        })),
        ..Default::default()
    };
    let bridge = iuredesk_mcp::start_bridge(store, opts).unwrap();
    // La app tiene el almacén abierto: si la CLI lo abriera directo, fallaría.
    let o = cli(d, &["--sample", "contactos", "carmen"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    assert!(o.out.contains("Carmen"));
    let o = cli(d, &["--sample", "comando", "contacts.merge_duplicates"]);
    assert_eq!(o.code, EXIT_CONFIRM, "{o:?}");
    let o = cli(d, &["--json", "--sample", "comando", "contacts.merge_duplicates"]);
    assert_eq!(serde_json::from_str::<Value>(&o.out).unwrap()["confirm"], "contacts.merge_duplicates:yes");
    let o = cli(d, &["--sample", "comando", "contacts.merge_duplicates:yes"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    assert_eq!(o.out, "Se fusionaron 2 grupos\n");
    assert_eq!(got.lock().unwrap().len(), 3);
    drop(bridge);
}

/// Enviar con la ventana cerrada: sale por la bandeja de salida (transporte sin red del ejemplo),
/// con su adjunto, y queda en «Enviados».
#[test]
fn send_with_the_window_closed() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // Sin ventana para deshacer (la prueba no espera 10 s).
    std::fs::write(d.join("prefs.json"), r#"{"send_undo_secs": 0}"#).unwrap();
    std::fs::write(d.join("acta.txt"), "acta").unwrap();
    let o = cli(
        d,
        &[
            "--sample",
            "enviar",
            "--para",
            "ana@example.com",
            "--asunto",
            "Desde la CLI",
            "--adjunto",
            "acta.txt",
            "Hola **Ana**",
        ],
    );
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    assert!(o.out.contains("Enviado a ana@example.com"), "{}", o.out);
    let o = cli(d, &["--json", "--sample", "buscar", "subject:\"Desde la CLI\"", "-n", "5"]);
    let v: Value = serde_json::from_str(&o.out).unwrap();
    let hit = &v["results"][0];
    assert_eq!(hit["subject"], "Desde la CLI", "{v}");
    assert_eq!(hit["has_attachments"], true);
    // Sin destinatario: uso; adjunto que no existe o cuenta desconocida: error y nada sale.
    assert_eq!(cli(d, &["--sample", "enviar", "--asunto", "x", "hola"]).code, EXIT_USAGE);
    let o = cli(d, &["--sample", "enviar", "--para", "a@b.mx", "--adjunto", "no-existe.pdf", "hola"]);
    assert_eq!(o.code, EXIT_ERROR, "{o:?}");
    assert!(o.err.contains("no-existe.pdf"));
    let o = cli(d, &["--sample", "enviar", "--para", "a@b.mx", "--cuenta", "nadie@x.mx", "hola"]);
    assert_eq!(o.code, EXIT_ERROR, "{o:?}");
    // El ejemplo no tiene cuentas que sincronizar: lo dice y termina.
    let o = cli(d, &["--sample", "sync"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    assert!(o.out.contains("No hay cuentas"), "{}", o.out);
}

#[test]
fn export_and_import() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let o = cli(d, &["--sample", "exportar", "contactos", "todos.vcf"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    let vcf = std::fs::read_to_string(d.join("todos.vcf")).unwrap();
    let cards = vcf.matches("BEGIN:VCARD").count();
    assert!(cards > 10, "{cards}");
    assert_eq!(cards, vcf.matches("END:VCARD").count());
    // No pisa lo que ya existe, salvo que se pida.
    let o = cli(d, &["--sample", "exportar", "contactos", "todos.vcf"]);
    assert_eq!(o.code, EXIT_ERROR);
    assert!(o.err.contains("--sobrescribir"), "{o:?}");
    assert_eq!(cli(d, &["--sample", "exportar", "contactos", "todos.vcf", "--sobrescribir"]).code, EXIT_OK);
    // Calendario: un solo VCALENDAR, cada zona una vez, que se vuelve a leer.
    assert_eq!(cli(d, &["--sample", "exportar", "calendario", "cal.ics"]).code, EXIT_OK);
    let ics = std::fs::read_to_string(d.join("cal.ics")).unwrap();
    assert_eq!(ics.matches("BEGIN:VCALENDAR").count(), 1);
    let cal = iuredesk_dav::ICalendar::parse(&ics).unwrap();
    assert!(cal.events().count() > 5);
    let tz: Vec<_> = cal.vtimezones().iter().filter_map(|z| z.text("TZID")).collect();
    let mut uniq = tz.clone();
    uniq.dedup();
    assert_eq!(tz.len(), uniq.len(), "{tz:?}");
    // Correo: con dos cuentas hay que decir cuál; cada mensaje empieza con «From ».
    let o = cli(d, &["--sample", "exportar", "correo", "env.mbox", "--de", "Enviados"]);
    assert_eq!(o.code, EXIT_ERROR, "{o:?}");
    assert!(o.err.contains("--cuenta"));
    let labels = iuredesk_store::Store::open(d.join("sample")).unwrap().account_labels().unwrap();
    let email = labels[0].email.clone();
    let o = cli(d, &["--sample", "exportar", "correo", "env.mbox", "--de", "Enviados", "--cuenta", &email]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    let mbox = std::fs::read(d.join("env.mbox")).unwrap();
    assert!(mbox.starts_with(b"From MAILER-DAEMON "));
    // Importar lo exportado: un .ics a un almacén nuevo.
    let other = tempfile::tempdir().unwrap();
    iuredesk_store::Store::open(other.path().join("store")).unwrap();
    let path = d.join("cal.ics").display().to_string();
    let o = cli(other.path(), &["--json", "importar", &path]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    let v: Value = serde_json::from_str(&o.out).unwrap();
    assert!(v["eventos"].as_u64().unwrap() > 5, "{v}");
    assert_eq!(cli(d, &["--sample", "importar"]).code, EXIT_USAGE);
    assert_eq!(cli(d, &["--sample", "importar", "no-existe.mbox"]).code, EXIT_ERROR);
    assert_eq!(cli(d, &["--sample", "exportar", "fotos", "x.zip"]).code, EXIT_USAGE);
}

/// Con la ventana abierta: enviar lo hace ella; exportar corre en el puente sobre su almacén.
#[test]
fn send_and_export_through_the_open_window() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let store = Arc::new(iuredesk_store::sample::open_sample(d.join("sample")).unwrap());
    let sent: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let sink = sent.clone();
    let opts = iuredesk_mcp::BridgeOptions {
        runtime_dir: Some(d.join("rt")),
        on_send: Some(Arc::new(move |v: Value| {
            sink.lock().unwrap().push(v);
            json!({"status": "ok", "text": "Enviando a ana@example.com…"})
        })),
        ..Default::default()
    };
    let bridge = iuredesk_mcp::start_bridge(store, opts).unwrap();
    std::fs::write(d.join("a.pdf"), "pdf").unwrap();
    let o = cli(d, &["--sample", "enviar", "--para", "ana@example.com", "--adjunto", "a.pdf", "Hola"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    let got = sent.lock().unwrap().clone();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0]["to"], "ana@example.com");
    // La ruta va absoluta (la app tiene otra carpeta de trabajo).
    assert_eq!(got[0]["attachments"][0], d.join("a.pdf").display().to_string());
    let o = cli(d, &["--sample", "exportar", "contactos", "c.vcf"]);
    assert_eq!(o.code, EXIT_OK, "{o:?}");
    assert!(std::fs::read_to_string(d.join("c.vcf")).unwrap().contains("BEGIN:VCARD"));
    drop(bridge);
}
