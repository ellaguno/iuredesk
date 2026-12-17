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
