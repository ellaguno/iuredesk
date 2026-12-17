//! IureDesk — binario de escritorio.
//!
//! `iuredesk [--sample] [--minimized] [mailto:… | archivo.eml|.ics|.vcf | iuredesk://…]` ·
//! `iuredesk --mcp [--sample]`
//! - `--sample`: abre (y la primera vez crea) un buzón de ejemplo en la carpeta de datos.
//! - Sin cuentas ni `--sample` se muestra la bienvenida con el asistente de alta.
//! - Un argumento `mailto:` abre el redactor con los datos del enlace; un `.eml`, `.ics` o `.vcf`
//!   se muestra en su ventana (R1.2); `iuredesk://message/<Message-ID>`, `…/event/<UID>` y
//!   `…/compose?to=…` llevan al mensaje, al evento o al redactor.
//! - **Una sola instancia** (R1.2): si IureDesk ya está abierto con el mismo almacén, se le pasan
//!   los argumentos por el puente IPC (que trae su ventana al frente) y este proceso termina.
//! - **macOS** (R1.4): el sistema no pasa enlaces ni archivos por argumento sino como Apple Events
//!   (`kAEGetURL`, `kAEOpenDocuments`); `iuredesk-macos-events` los recoge desde antes del primer
//!   cuadro y entran por el mismo camino que los argumentos.
//! - `--minimized`: arranca minimizado (lo usa «Abrir IureDesk al iniciar sesión»). Instalada
//!   desde Microsoft Store la abre la StartupTask del paquete, que no pasa argumentos: entonces
//!   decide la marca de `iuredesk_desktop::autostart::start_minimized_by_system`.
//! - `--version`: versión y si corre como paquete MSIX (Microsoft Store), y termina.
//! - `--mcp`: servidor MCP por stdio (Claude, Copilot). Si la ventana está abierta, cada llamada
//!   corre dentro de ella por el puente IPC; si no, abre el almacén solo durante la llamada.
//! - `IUREDESK_DATA_DIR=/ruta` usa esa carpeta para todo (almacén, cuentas y preferencias): sirve
//!   para probar con una cuenta real sin tocar la instalación normal.
//! - **Dibujo**: wgpu (Metal, Vulkan, DX12); si no hay adaptador (máquinas virtuales sin
//!   aceleración, Macs Intel viejas, Linux sin Vulkan) se usa glow (OpenGL del sistema).
//!   `IUREDESK_RENDERER=glow|wgpu` lo fuerza.
//! - `IUREDESK_NATIVE_DECORATIONS=1` usa la barra de título del sistema (`0`, la integrada); sin
//!   la variable decide la preferencia «Barra de título del sistema».
//! - **Windows**: en las compilaciones de entrega es una app de ventanas (sin consola detrás; la
//!   terminal mostraba además el registro de Mesa en máquinas virtuales). `--mcp` sigue funcionando
//!   porque el cliente le pasa sus tuberías de entrada y salida; `--help` en una consola no se ve.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unimplemented,
    clippy::todo,
    clippy::unreachable
)]

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use iuredesk_accounts::{AccountStore, KeyringStore, MemoryStore, SecretStore};
use iuredesk_engine::{OfflineTransport, Prefs, Session, SessionConfig, Zone};
use iuredesk_ui::{DeskApp, Notifier, Options};

const HELP: &str = "IureDesk — correo, calendario, contactos, notas y tareas

Uso: iuredesk [--sample] [--minimized] [mailto:… | archivo | iuredesk://…]
     iuredesk --mcp [--sample]

  --sample      buzón de ejemplo (no toca tus cuentas)
  --minimized   arranca minimizado
  --mcp         servidor MCP por stdio (Claude Desktop, VS Code/Copilot)
  --version     versión (y si es la de Microsoft Store)
  --help        esta ayuda
  mailto:…      abre el redactor con los datos del enlace
  archivo       .eml (mensaje), .ics (evento o invitación), .vcf (contactos)
  iuredesk://message/<Message-ID> · iuredesk://event/<UID> · iuredesk://compose?to=…

Si IureDesk ya está abierto, le pasa lo pedido y lo trae al frente.

Variables:
  IUREDESK_DATA_DIR=/ruta   carpeta de datos propia (almacén, cuentas y preferencias)
  IUREDESK_NATIVE_DECORATIONS=1   barra de título del sistema (0 = la integrada)
  IUREDESK_RENDERER=glow|wgpu     fuerza el motor de dibujo (sin ella: wgpu y, si no hay, glow)
";

/// Carpeta de datos elegida con `IUREDESK_DATA_DIR`, si hay.
fn data_override() -> Option<PathBuf> {
    std::env::var_os("IUREDESK_DATA_DIR").filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// R3.3: informes de fallos.
fn crash_dir() -> PathBuf {
    data_dir().join("crash")
}

fn data_dir() -> PathBuf {
    data_override().unwrap_or_else(|| dirs::data_dir().unwrap_or_else(std::env::temp_dir).join("iuredesk"))
}

/// Lo que llega con la ventana abierta (otra instancia, clic en una notificación) y cómo
/// despertar a la interfaz para que lo atienda.
#[derive(Clone, Default)]
struct Wake {
    incoming: iuredesk_ui::Incoming,
    ctx: Arc<OnceLock<egui::Context>>,
    /// P.12: peticiones de `iuredesk-cli` por el puente, con quién espera la respuesta.
    commands: Arc<std::sync::Mutex<Vec<(CliRequest, Reply)>>>,
}

/// Lo que pide `iuredesk-cli` a la ventana.
enum CliRequest {
    Command(String),
    Send(Box<iuredesk_engine::session::SendRequest>),
}

/// Respuesta a un comando de la CLI.
type Reply = std::sync::mpsc::SyncSender<iuredesk_engine::command_report::CommandReport>;

/// Lo que espera el puente a que la ventana conteste un comando.
const COMMAND_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

impl Wake {
    fn push(&self, args: Vec<String>) {
        if let Ok(mut q) = self.incoming.lock() {
            // Acotado: una ráfaga de peticiones no crece sin límite.
            if q.len() < 64 {
                q.push(args);
            }
        }
        if let Some(ctx) = self.ctx.get() {
            ctx.request_repaint();
        }
    }
}

impl Wake {
    /// P.12: pasa un comando a la ventana y espera su respuesta (con tope: si la ventana está
    /// ocupada o minimizada sin repintar, la CLI recibe un error claro y no se cuelga).
    fn command(&self, id: String) -> serde_json::Value {
        self.ask(CliRequest::Command(id))
    }

    /// P.12: `iuredesk-cli enviar` con la ventana abierta.
    fn send(&self, args: serde_json::Value) -> serde_json::Value {
        match serde_json::from_value::<iuredesk_engine::session::SendRequest>(args) {
            Ok(r) => self.ask(CliRequest::Send(Box::new(r))),
            Err(e) => serde_json::json!({"status": "error", "text": e.to_string()}),
        }
    }

    fn ask(&self, req: CliRequest) -> serde_json::Value {
        use iuredesk_engine::command_report::{CommandReport, ReportStatus};
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let queued = match self.commands.lock() {
            Ok(mut q) if q.len() < 16 => {
                q.push((req, tx));
                true
            }
            _ => false,
        };
        if let Some(ctx) = self.ctx.get() {
            ctx.request_repaint();
        }
        let r = if queued { rx.recv_timeout(COMMAND_WAIT).ok() } else { None };
        let r = r.unwrap_or_else(|| {
            CommandReport::error(iuredesk_engine::Text::new(
                "The IureDesk window did not answer; try again.",
                "La ventana de IureDesk no contestó; inténtalo de nuevo.",
            ))
        });
        let mut v = serde_json::json!({"status": r.status.as_str(), "text": r.text.get()});
        if r.status == ReportStatus::Confirm
            && let Some(c) = r.confirm
        {
            v["confirm"] = serde_json::Value::String(c);
        }
        v
    }
}

/// Notificaciones del sistema (Linux: D-Bus con zbus; Windows: avisos de WinRT; macOS:
/// UserNotifications). El clic abre el mensaje o el evento en esta ventana.
fn notifier(wake: &Wake) -> Option<Notifier> {
    let w = wake.clone();
    let on_click: iuredesk_desktop::notify::OnClick =
        Arc::new(move |link: Option<String>| w.push(link.into_iter().collect()));
    let labels = iuredesk_desktop::notify::Labels {
        open: iuredesk_engine::pick("Open", "Abrir").to_string(),
        archive: iuredesk_engine::pick("Archive", "Archivar").to_string(),
        reply: iuredesk_engine::pick("Reply", "Responder").to_string(),
    };
    iuredesk_desktop::notify::system_notifier(labels, on_click)
}

/// Icono de la ventana (X11, Windows y macOS; en Wayland el escritorio lo toma del `.desktop` por
/// el `app_id`).
fn window_icon() -> Option<egui::IconData> {
    decode_icon(include_bytes!("../../../assets/icons/iuredesk-128.png"))
}

/// R1.2: icono de la bandeja del sistema (64 px; el sistema lo reduce).
fn tray_icon_rgba() -> Option<egui::IconData> {
    decode_icon(include_bytes!("../../../assets/icons/iuredesk-64.png"))
}

fn decode_icon(png_bytes: &[u8]) -> Option<egui::IconData> {
    let mut dec = png::Decoder::new(std::io::Cursor::new(png_bytes));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut reader = dec.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    buf.truncate(info.buffer_size());
    if info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        _ => return None,
    };
    Some(egui::IconData { rgba, width: info.width, height: info.height })
}

/// La línea de órdenes ya interpretada.
#[derive(Debug, Default, PartialEq, Eq)]
struct Cli {
    sample: bool,
    minimized: bool,
    help: bool,
    /// Lo que se abre, con rutas absolutas (se puede reenviar a otra instancia).
    targets: Vec<String>,
    /// Primera opción desconocida.
    unknown: Option<String>,
    /// Argumentos que no se saben abrir (se avisan y se ignoran).
    ignored: Vec<String>,
}

fn parse_cli(args: &[String], cwd: Option<&std::path::Path>) -> Cli {
    let mut cli = Cli::default();
    for a in args.iter().take(256) {
        match a.as_str() {
            "--sample" => cli.sample = true,
            "--minimized" => cli.minimized = true,
            "--help" | "-h" => cli.help = true,
            // macOS antiguo pasa el número de proceso al abrir desde el Finder.
            x if x.starts_with("-psn_") => {}
            x if x.starts_with("--") => {
                if cli.unknown.is_none() {
                    cli.unknown = Some(x.to_string());
                }
            }
            x => match iuredesk_engine::open::parse_target(x, cwd) {
                Some(t) if cli.targets.len() < iuredesk_mcp::bridge::MAX_OPEN_ARGS => cli.targets.push(t.to_arg()),
                Some(_) => {}
                None => cli.ignored.push(x.chars().take(200).collect()),
            },
        }
    }
    cli
}

/// ¿Barra de título del sistema? La variable manda sobre la preferencia.
fn native_decorations(pref: bool) -> bool {
    match std::env::var("IUREDESK_NATIVE_DECORATIONS").ok().as_deref().map(str::trim) {
        Some("1" | "true" | "yes") => true,
        Some("0" | "false" | "no") => false,
        _ => pref,
    }
}

/// Orden de los botones de la ventana del escritorio (GNOME: `button-layout`) por el portal de
/// configuración XDG. Se espera como mucho 300 ms: si el bus tarda, se usa el orden de siempre.
#[cfg(target_os = "linux")]
fn button_layout() -> Option<String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("iuredesk-button-layout".into())
        .spawn(move || {
            let _ = tx.send(read_button_layout());
        })
        .ok()?;
    rx.recv_timeout(std::time::Duration::from_millis(300)).ok().flatten()
}

#[cfg(target_os = "linux")]
fn read_button_layout() -> Option<String> {
    use zbus::zvariant::{OwnedValue, Value};
    let conn = zbus::blocking::Connection::session().ok()?;
    let call = |method: &str| {
        conn.call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Settings"),
            method,
            &("org.gnome.desktop.wm.preferences", "button-layout"),
        )
    };
    // `ReadOne` (portales nuevos) da el valor; `Read` (viejos) lo da dentro de otra variante.
    let value: OwnedValue = match call("ReadOne") {
        Ok(m) => m.body().deserialize().ok()?,
        Err(_) => call("Read").ok()?.body().deserialize().ok()?,
    };
    let mut v: &Value = &value;
    // Variantes anidadas, con límite.
    for _ in 0..4 {
        match v {
            Value::Value(inner) => v = inner,
            Value::Str(s) => return Some(s.as_str().chars().take(256).collect()),
            _ => return None,
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
fn button_layout() -> Option<String> {
    None
}

/// BUG-FREEZE: presentación sin espera de vsync. egui pinta las ventanas de lectura (viewports
/// inmediatos) en cada cuadro de la principal sin mirar si se ven; con FIFO, Wayland + NVIDIA deja
/// `get_current_texture` bloqueado para siempre cuando esa ventana está tapada o en otro escritorio,
/// y la aplicación entera se congela. `AutoNoVsync` (Immediate → Mailbox → Fifo) no espera al
/// compositor; como solo repintamos cuando hay cambios, no gasta más.
fn wgpu_options() -> eframe::WgpuConfiguration {
    eframe::WgpuConfiguration {
        surface: eframe::SurfaceConfig {
            present_mode: eframe::wgpu::PresentMode::AutoNoVsync,
            desired_maximum_frame_latency: Some(2),
        },
        ..Default::default()
    }
}

/// Motor de dibujo pedido con `IUREDESK_RENDERER`, si se reconoce.
fn renderer_override(value: Option<&str>) -> Option<eframe::Renderer> {
    match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("glow" | "gl" | "opengl") => Some(eframe::Renderer::Glow),
        Some("wgpu") => Some(eframe::Renderer::Wgpu),
        _ => None,
    }
}

/// wgpu si encuentra un adaptador con los backends compilados; si no, glow. Sin esto, una Mac sin
/// adaptador Metal (VM, Intel vieja) terminaba con «No suitable graphics adapter found» sin
/// mostrar nada. Consultar adaptadores no crea dispositivos y vuelve en milisegundos; se espera
/// como mucho 3 s (un controlador colgado no detiene el arranque: se usa glow).
fn pick_renderer() -> eframe::Renderer {
    if let Some(r) = renderer_override(std::env::var("IUREDESK_RENDERER").ok().as_deref()) {
        return r;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().name("iuredesk-gpu-probe".into()).spawn(move || {
        let instance = eframe::wgpu::Instance::new(eframe::wgpu::InstanceDescriptor::new_without_display_handle());
        let adapters = pollster::block_on(instance.enumerate_adapters(eframe::wgpu::Backends::all()));
        let _ = tx.send(!adapters.is_empty());
    });
    let has_adapter = spawned.is_ok() && rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap_or(false);
    if has_adapter {
        eframe::Renderer::Wgpu
    } else {
        eprintln!("IureDesk: wgpu no encontró un adaptador gráfico; se usa OpenGL (glow).");
        eframe::Renderer::Glow
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // R3.3: un pánico (de una dependencia) deja su informe para ofrecerlo al volver a abrir.
    iuredesk_engine::crash::install(crash_dir());
    // Antes de cualquier salida: en modo MCP, stdout es solo del protocolo.
    if args.first().map(String::as_str) == Some("--mcp") {
        let sample = args.iter().any(|a| a == "--sample");
        let dir = data_dir().join(if sample { "sample" } else { "store" });
        // P.9: con la app cerrada, el MCP abre el almacén; si está cifrado, con la llave del llavero.
        let key = (!sample && iuredesk_store::Store::is_encrypted_at(&dir))
            .then(|| KeyringStore.get(iuredesk_accounts::LOCAL_SECRETS_ID, iuredesk_accounts::SecretPurpose::StoreKey))
            .and_then(|r| r.ok().flatten())
            .and_then(|h| iuredesk_store::StoreKey::from_hex(&h));
        return ExitCode::from(u8::try_from(iuredesk_mcp::run_stdio(&dir, key).clamp(0, 255)).unwrap_or(1));
    }
    if matches!(args.first().map(String::as_str), Some("--version" | "-V")) {
        print!("{}", version_text(iuredesk_desktop::store::packaged()));
        return ExitCode::SUCCESS;
    }
    let cwd = std::env::current_dir().ok();
    let cli = parse_cli(&args, cwd.as_deref());
    if cli.help {
        print!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if let Some(bad) = &cli.unknown {
        eprintln!("Opción desconocida: {bad}\n\n{HELP}");
        return ExitCode::from(2);
    }
    for x in &cli.ignored {
        eprintln!("IureDesk no sabe abrir «{x}» (se ignora).");
    }
    // Una sola instancia: si ya hay una ventana con este almacén, que lo atienda ella.
    let store_dir = data_dir().join(if cli.sample { "sample" } else { "store" });
    if let Some(client) = iuredesk_mcp::BridgeClient::discover(&store_dir, None) {
        match client.open(&cli.targets) {
            Ok(()) => return ExitCode::SUCCESS,
            // No contesta (se cerró mal): arrancar normalmente.
            Err(iuredesk_mcp::bridge::BridgeCallError::Unreachable(_)) => {}
            Err(e) => eprintln!("IureDesk ya está abierto pero no aceptó la petición: {e}"),
        }
    }

    let changed = Arc::new(AtomicBool::new(false));
    let wake = Wake::default();
    let (mut session, bridge, notices) = match open_session(cli.sample, &changed, &wake) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("IureDesk no pudo abrir tus datos: {e}");
            return ExitCode::FAILURE;
        }
    };
    // «Mi día» o donde se dejó la última vez (Ajustes → General).
    session.open_at_start();
    let native = native_decorations(session.prefs.native_decorations);
    let chrome = (!native).then(|| iuredesk_ui::WindowChrome::for_this_os(button_layout().as_deref()));
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("IureDesk")
        .with_app_id(iuredesk_desktop::launch::window_app_id())
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([880.0, 560.0]);
    if let Some(icon) = window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    if chrome.is_some() {
        // macOS: los semáforos del sistema se quedan sobre nuestra barra; en Linux y Windows la
        // barra entera es nuestra (sin decoraciones, ventana opaca).
        viewport = if cfg!(target_os = "macos") {
            viewport.with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false)
        } else {
            viewport.with_decorations(false).with_transparent(false)
        };
    }
    let mut app = DeskApp::new(
        session,
        Options {
            system_fonts: true,
            no_theme_watch: false,
            mailto: None,
            notifier: notifier(&wake),
            external_change: Some(changed),
            chrome,
            open: cli.targets,
            incoming: Some(Arc::clone(&wake.incoming)),
            crash_dir: Some(crash_dir()),
        },
    );
    for t in notices {
        app.show_notice(iuredesk_engine::Notice::info(t.en, t.es));
    }

    let options = eframe::NativeOptions {
        viewport,
        renderer: pick_renderer(),
        wgpu_options: wgpu_options(),
        ..Default::default()
    };
    let minimize = cli.minimized || iuredesk_desktop::autostart::start_minimized_by_system();
    let ctx_slot = Arc::clone(&wake.ctx);
    // R1.4: antes del bucle de eventos, para no perder el enlace o archivo con que se lanzó.
    apple_events(&wake);
    let app_wake = wake.clone();
    let creator = move |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, _> {
        let _ = ctx_slot.set(cc.egui_ctx.clone());
        Ok(Box::new(App {
            app,
            _bridge: bridge,
            minimize,
            wake: app_wake,
            tray: None,
            tray_tried: false,
            quit: Arc::new(AtomicBool::new(false)),
            quitting: false,
            unread_at: None,
        }))
    };
    match eframe::run_native("IureDesk", options, Box::new(creator)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("IureDesk no pudo abrir la ventana: {e}");
            ExitCode::FAILURE
        }
    }
}

/// `iuredesk --version`.
fn version_text(packaged: bool) -> String {
    let store = if packaged { "sí (la actualiza la Store)" } else { "no" };
    format!("iuredesk {}\nMicrosoft Store (MSIX): {store}\n", env!("CARGO_PKG_VERSION"))
}

/// macOS: registra los manejadores de Apple Events (enlaces `mailto:`/`iuredesk://` y archivos
/// `.eml`/`.ics`/`.vcf`); lo que llega despierta a la ventana y se lee en cada cuadro. En los demás
/// sistemas no hace nada.
fn apple_events(wake: &Wake) {
    if let Err(e) = iuredesk_macos_events::install() {
        eprintln!("IureDesk: no se pueden recibir enlaces ni archivos del sistema ({e})");
        return;
    }
    let ctx = Arc::clone(&wake.ctx);
    iuredesk_macos_events::set_waker(Arc::new(move || {
        if let Some(c) = ctx.get() {
            c.request_repaint();
        }
    }));
}

/// Puente IPC para `iuredesk --mcp` (redb admite un solo proceso): las herramientas corren dentro
/// de la app y, si escriben, marcan `changed` para que la interfaz recargue. Si no arranca, la app
/// sigue (el MCP dirá que IureDesk está abierto).
fn bridge(
    store: &Arc<iuredesk_store::Store>,
    changed: &Arc<AtomicBool>,
    wake: &Wake,
) -> Option<iuredesk_mcp::BridgeHandle> {
    let flag = Arc::clone(changed);
    let w = wake.clone();
    let w2 = wake.clone();
    let w3 = wake.clone();
    iuredesk_mcp::start_bridge(
        Arc::clone(store),
        iuredesk_mcp::BridgeOptions {
            on_change: Some(Arc::new(move |_tool: &str| flag.store(true, Ordering::Release))),
            // R1.2: otra instancia nos pasa sus archivos y enlaces.
            on_open: Some(Arc::new(move |args: Vec<String>| w.push(args))),
            // P.12: `iuredesk-cli comando …` con la ventana abierta.
            on_command: Some(Arc::new(move |id: String| w2.command(id))),
            on_send: Some(Arc::new(move |args| w3.send(args))),
            ..Default::default()
        },
    )
    .map_err(|e| eprintln!("IureDesk: puente MCP no disponible ({e})"))
    .ok()
}

type Opened = (Session, Option<iuredesk_mcp::BridgeHandle>, Vec<iuredesk_engine::Text>);

fn open_session(sample: bool, changed: &Arc<AtomicBool>, wake: &Wake) -> Result<Opened, String> {
    let dir = data_dir();
    let prefs_path = match data_override() {
        Some(d) => Some(d.join("prefs.json")),
        None => Prefs::default_path(),
    };
    if sample {
        let store = Arc::new(iuredesk_store::sample::open_sample(dir.join("sample")).map_err(|e| e.to_string())?);
        let handle = bridge(&store, changed, wake);
        let secrets: Arc<dyn SecretStore> = Arc::new(MemoryStore::default());
        return Session::new(SessionConfig {
            store,
            accounts: None,
            secrets,
            prefs_path,
            now: None,
            // El buzón de ejemplo pone sus citas en horas de tu zona.
            zone: Zone::Local,
            sample: true,
            // Sin red: enviar deja la copia en «Enviados» sin salir del equipo.
            sync: None,
            transport: Some(Arc::new(OfflineTransport)),
        })
        .map(|s| (s, handle, Vec::new()))
        .map_err(|e| e.text().get().to_string());
    }
    // P.9: la llave del llavero; cifrar o descifrar según «Cifrar los datos de este equipo».
    let want = prefs_path.as_deref().map(Prefs::load).unwrap_or_default().encrypt_store;
    let store_dir = dir.join("store");
    let change = iuredesk_engine::store_open::pending_change(&store_dir, want);
    if change != iuredesk_engine::store_open::PendingChange::None {
        eprintln!(
            "{}",
            iuredesk_engine::pick(
                "IureDesk is converting your local data; it will open when it finishes…",
                "IureDesk está convirtiendo tus datos locales; se abrirá al terminar…"
            )
        );
    }
    let mut last = 0u64;
    let mut progress = |done: u64, total: u64| {
        let pct = done.saturating_mul(100) / total.max(1);
        if pct >= last.saturating_add(10) {
            last = pct;
            eprintln!("  {pct} %");
        }
    };
    let opened = iuredesk_engine::store_open::open_store(&store_dir, &KeyringStore, want, &mut progress)
        .map_err(|e| e.get().to_string())?;
    let notices = opened.notices;
    let store = Arc::new(opened.store);
    let handle = bridge(&store, changed, wake);
    let accounts = match data_override() {
        Some(d) => Some(AccountStore::at(d.join("accounts.json"))),
        None => AccountStore::open_default().ok(),
    };
    Session::new(SessionConfig {
        store,
        accounts,
        secrets: Arc::new(KeyringStore),
        prefs_path,
        now: None,
        zone: Zone::Local,
        sample: false,
        sync: Some(iuredesk_engine::iuredesk_sync::SyncOptions::default()),
        transport: None,
    })
    .map(|s| (s, handle, notices))
    .map_err(|e| e.text().get().to_string())
}

/// La ventana y el puente MCP (vive lo que la ventana; al soltarlo se borra el punto de acceso).
struct App {
    app: DeskApp,
    _bridge: Option<iuredesk_mcp::BridgeHandle>,
    /// `--minimized`: minimizar en el primer cuadro.
    minimize: bool,
    /// Bandeja de lo que llega con la ventana abierta (aquí entran los Apple Events de macOS).
    wake: Wake,
    /// R1.2: icono en la bandeja del sistema (se crea en el primer cuadro: macOS lo pide con el
    /// bucle de eventos en marcha) y si ya se intentó con la preferencia actual.
    tray: Option<iuredesk_desktop::tray::Tray>,
    tray_tried: bool,
    /// «Salir» desde la bandeja: cerrar de verdad aunque «Seguir en la bandeja» esté puesto.
    quit: Arc<AtomicBool>,
    quitting: bool,
    unread_at: Option<std::time::Instant>,
}

impl App {
    /// R1.2: pone o quita el icono según la preferencia, y le pasa los no leídos.
    fn tray(&mut self, ctx: &egui::Context) {
        let want = self.app.session.prefs.tray_icon;
        if !want {
            self.tray = None;
            self.tray_tried = false;
            return;
        }
        if self.tray.is_none() && !self.tray_tried {
            self.tray_tried = true;
            let (wake, quit, ctx2) = (self.wake.clone(), Arc::clone(&self.quit), ctx.clone());
            let on: iuredesk_desktop::tray::OnTray = Arc::new(move |e| {
                use iuredesk_desktop::tray::TrayEvent;
                match e {
                    // Lo que entra por `wake` trae la ventana al frente.
                    TrayEvent::Open => wake.push(vec![iuredesk_desktop::notify::FOCUS_LINK.to_string()]),
                    TrayEvent::NewMessage => wake.push(vec!["mailto:".to_string()]),
                    TrayEvent::Quit => quit.store(true, Ordering::Release),
                }
                ctx2.request_repaint();
            });
            let labels = iuredesk_desktop::tray::TrayLabels {
                open: iuredesk_engine::pick("Open IureDesk", "Abrir IureDesk").to_string(),
                new_message: iuredesk_engine::pick("New message", "Nuevo mensaje").to_string(),
                quit: iuredesk_engine::pick("Quit", "Salir").to_string(),
            };
            self.tray = tray_icon_rgba()
                .and_then(|i| iuredesk_desktop::tray::Tray::start(i.rgba, i.width.min(i.height), &labels, on));
        }
        // Los no leídos, cada pocos segundos.
        if let Some(t) = &mut self.tray
            && self.unread_at.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(3))
        {
            self.unread_at = Some(std::time::Instant::now());
            let n = self.app.session.unified_unread(iuredesk_model::FolderRole::Inbox);
            t.set_unread(n, iuredesk_engine::lang::spanish());
        }
    }

    /// R1.2: con «Seguir en la bandeja», cerrar la ventana la minimiza y IureDesk sigue
    /// sincronizando y avisando. No se oculta: una ventana oculta deja de recibir cuadros en
    /// algunos sistemas (y entonces «Abrir» desde la bandeja no se atendería), y en GNOME sin la
    /// extensión de AppIndicator el icono no se ve y no habría cómo volver.
    fn close_to_tray(&mut self, ctx: &egui::Context) {
        if self.quit.swap(false, Ordering::AcqRel) {
            self.quitting = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let keep = self.tray.is_some() && self.app.session.prefs.close_to_tray && !self.quitting;
        if keep && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        if std::mem::take(&mut self.minimize) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        // R1.4: enlaces y archivos que macOS mandó como Apple Events (vacío en otros sistemas).
        let from_os = iuredesk_macos_events::drain();
        if !from_os.is_empty() {
            self.wake.push(from_os);
        }
        let ctx = ui.ctx().clone();
        // P.12: comandos de la CLI (la respuesta vuelve al hilo del puente que espera).
        let cmds: Vec<(CliRequest, Reply)> =
            self.wake.commands.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        for (req, tx) in cmds {
            let r = match req {
                CliRequest::Command(id) => self.app.run_external(&ctx, &id),
                CliRequest::Send(r) => self.app.send_external(&ctx, &r),
            };
            let _ = tx.send(r);
        }
        self.tray(&ctx);
        self.close_to_tray(&ctx);
        self.app.ui(ui);
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.app.raw_input_hook(ctx, raw_input);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.app.shutdown();
    }
}

#[cfg(test)]
mod tests {
    /// Regresión (dueño 2026-11-03): en Windows se abría una terminal junto a la ventana.
    #[test]
    fn windows_release_has_no_console() {
        let src = include_str!("main.rs");
        let attr = concat!("#![cfg_attr(all(windows, not(debug_assertions)), ", "windows_subsystem = \"windows\")]");
        assert!(src.lines().any(|l| l.trim() == attr), "falta el subsistema de ventanas");
    }

    /// Regresión (dueño 2026-11-10): en una Mac Intel sin adaptador Metal la app terminaba con
    /// «No suitable graphics adapter found» y no se veía nada. Debe haber respaldo glow y el
    /// arranque debe elegir el motor en vez de usar siempre wgpu.
    #[test]
    fn falls_back_to_glow_without_gpu_adapter() {
        use super::renderer_override as r;
        assert_eq!(r(Some("glow")), Some(eframe::Renderer::Glow));
        assert_eq!(r(Some(" OpenGL ")), Some(eframe::Renderer::Glow));
        assert_eq!(r(Some("wgpu")), Some(eframe::Renderer::Wgpu));
        assert_eq!(r(Some("vulkan")), None);
        assert_eq!(r(None), None);
        let src = include_str!("main.rs");
        assert!(src.contains(concat!("renderer: ", "pick_renderer(),")), "el arranque no elige el motor");
    }

    #[test]
    fn surfaces_never_wait_for_vsync() {
        // Regresión BUG-FREEZE: con vsync, una ventana de lectura oculta congelaba la app.
        let o = super::wgpu_options();
        assert_eq!(o.surface.present_mode, eframe::wgpu::PresentMode::AutoNoVsync);
    }

    use super::*;

    fn args(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn linea_de_ordenes() {
        let cwd = std::path::Path::new("/home/ana/Descargas");
        let cli = parse_cli(
            &args(&["--sample", "factura.eml", "mailto:luis@example.com", "-psn_0_1234", "notas.txt", "--minimized"]),
            Some(cwd),
        );
        assert!(cli.sample && cli.minimized && !cli.help);
        assert_eq!(cli.unknown, None);
        assert_eq!(
            cli.targets,
            vec![cwd.join("factura.eml").to_string_lossy().into_owned(), "mailto:luis@example.com".to_string()]
        );
        assert_eq!(cli.ignored, vec!["notas.txt".to_string()]);
        let cli = parse_cli(&args(&["--borrar", "--otra"]), None);
        assert_eq!(cli.unknown.as_deref(), Some("--borrar"));
        let cli = parse_cli(&args(&["iuredesk://message/%3Ca%40b%3E", "file:///tmp/x.vcf"]), None);
        assert_eq!(cli.targets, vec!["iuredesk://message/a@b".to_string(), "/tmp/x.vcf".to_string()]);
        // Acotado.
        let many: Vec<String> = (0..500).map(|i| format!("/tmp/{i}.ics")).collect();
        assert_eq!(parse_cli(&many, None).targets.len(), iuredesk_mcp::bridge::MAX_OPEN_ARGS);
    }

    #[test]
    fn version() {
        let v = version_text(false);
        assert!(v.starts_with(&format!("iuredesk {}\n", env!("CARGO_PKG_VERSION"))), "{v}");
        assert!(v.contains("Microsoft Store (MSIX): no"));
        assert!(version_text(true).contains("Microsoft Store (MSIX): sí"));
    }

    #[test]
    fn icono_de_la_ventana() {
        let icon = window_icon().unwrap();
        assert_eq!((icon.width, icon.height), (128, 128));
        assert_eq!(icon.rgba.len(), 128 * 128 * 4);
    }
}
