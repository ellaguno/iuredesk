//! Captura sin pantalla de IureDesk con el buzón de ejemplo y un «ahora» fijo (determinista).
//!
//! `cargo run -p iuredesk-ui --example ui_shot -- /tmp/shot.png [--dark] [--density dense|compact|comfortable]
//!  [--module today|mail|calendar|contacts|notes|tasks|assistant|onboarding|provider|manual|duplicate] [--at HH:MM] [--palette[=texto]]
//!  [--html] [--month] [--view day|agenda|week|work_week|month] [--editor] [--invite] [--compose] [--send-warning] [--contact-photos] [--contact-group[=edit]] [--sig-logo] [--quick-steps] [--lang en|es] [--size 1440x900] [--ppp 1]
//!  [--ai reading|datascope|compose|triage|chat|minutes|panel] [--weather] [--today-edit] [--no-ai] [--import]
//!  [--two-instances]
//!  [--native-decorations | --chrome adwaita|windows|macos] [--hc] [--crop-height N]
//!  [--reader] [--focus] [--context-collapsed] [--strip] [--attachments [--attachments-menu]] [--emoji]
//!  [--note] [--contact-editor[=new]] [--meeting[=email]] [--google-description] [--today-bg color|gradient|image|commons-demo|commons]`
//!
//! UX-37: `--click X,Y` hace clic en ese punto antes de la captura y `--keys N` pulsa después N
//! veces la flecha derecha (para ver el cursor del redactor sobre un texto con formato).
//!
//! S1.20: con `--note`, `--diagram-menu` abre el menú del primer diagrama Mermaid,
//! `--diagram-editor` su editor de código (con un error a la vista) y `--diagram-viewer` el visor.
//!
//! UX-8: `--note` agrega una nota con tablas, casillas, código, cita, Mermaid, fórmula, nota al
//! pie y una imagen local (en una carpeta de notas temporal si no hay `--notes-dir`) y la muestra
//! en la vista previa nativa (UX-12: con IureEditor de mentira, para que se vea Notas).
//!
//! UX-3: `--reader` abre el mensaje en su ventana (sin pantalla, egui la dibuja dentro de la
//! principal); `--attachments` elige un mensaje con adjuntos y `--attachments-menu` abre el menú
//! del primero.
//!
//! Por omisión la ventana lleva la barra de título integrada con botones al estilo Adwaita;
//! `--native-decorations` la muestra como queda con la barra del sistema (sin botones).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{TimeZone, Utc};
use egui::vec2;
use egui_kittest::Harness;
use iuredesk_accounts::MemoryStore;
use iuredesk_engine::{DensityPref, Module, Session, SessionConfig, ThemePref, Zone};
use iuredesk_store::{Store, sample};
use iuredesk_ui::{DeskApp, Options, WindowChrome};

/// Cuentas de ejemplo para `--settings`.
fn demo_accounts() -> Vec<iuredesk_model::account::Account> {
    use iuredesk_model::account::{Account, AccountKind, AuthMethod, OAuthProvider, Protocol, Security, ServerConfig};
    let server = |protocol, host: &str, port, auth: AuthMethod, user: &str| ServerConfig {
        protocol,
        host: host.into(),
        port,
        security: Security::Tls,
        auth,
        username: user.into(),
    };
    let google = AuthMethod::OAuth2 { provider: OAuthProvider::Google };
    let ms = AuthMethod::OAuth2 { provider: OAuthProvider::Microsoft };
    vec![
        Account {
            id: "gmail-laura".into(),
            display_name: "Laura Méndez".into(),
            email: "laura.mendez@gmail.com".into(),
            kind: AccountKind::Gmail,
            incoming: server(Protocol::Imap, "imap.gmail.com", 993, google, "laura.mendez@gmail.com"),
            outgoing: server(Protocol::Smtp, "smtp.gmail.com", 465, google, "laura.mendez@gmail.com"),
            caldav_url: None,
            carddav_url: None,
            identities: Vec::new(),
            shared_of: None,
        },
        Account {
            id: "m365-laura".into(),
            display_name: "Laura Méndez".into(),
            email: "laura@outlook.com".into(),
            kind: AccountKind::Microsoft365,
            incoming: server(Protocol::Imap, "outlook.office365.com", 993, ms, "laura@outlook.com"),
            outgoing: server(Protocol::Smtp, "smtp.office365.com", 587, ms, "laura@outlook.com"),
            caldav_url: None,
            carddav_url: None,
            identities: Vec::new(),
            shared_of: None,
        },
        Account {
            id: "imap-despacho".into(),
            display_name: "Despacho Méndez".into(),
            email: "laura@despacho.example.org".into(),
            kind: AccountKind::Generic,
            incoming: server(Protocol::Imap, "mail.despacho.example.org", 993, AuthMethod::Password, "laura"),
            outgoing: server(Protocol::Smtp, "mail.despacho.example.org", 465, AuthMethod::Password, "laura"),
            caldav_url: Some("https://dav.despacho.example.org/cal/".into()),
            carddav_url: None,
            identities: Vec::new(),
            shared_of: None,
        },
    ]
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| -> Option<String> {
        args.iter()
            .position(|a| a == name)
            .and_then(|i| args.get(i + 1))
            .cloned()
            .or_else(|| args.iter().find_map(|a| a.strip_prefix(&format!("{name}="))).map(str::to_string))
    };
    let out = args
        .iter()
        .find(|a| a.ends_with(".png"))
        .cloned()
        .ok_or("uso: ui_shot RUTA.png [--dark] [--density …] [--module …] [--palette]")?;
    let module = flag("--module").unwrap_or_else(|| "mail".into());
    let dark = args.iter().any(|a| a == "--dark");
    let hc = args.iter().any(|a| a == "--hc");
    let density = flag("--density").and_then(|d| DensityPref::from_key(&d)).unwrap_or(DensityPref::Compact);
    if let Some(l) = flag("--lang") {
        iuredesk_ui::iurefficient_ui::lang::set_lang(iuredesk_ui::iurefficient_ui::lang::from_tag(&l));
        iuredesk_engine::lang::set_lang(iuredesk_engine::lang::from_tag(&l));
    } else {
        iuredesk_ui::iurefficient_ui::lang::set_lang(iuredesk_ui::iurefficient_ui::lang::Lang::Es);
        iuredesk_engine::lang::set_lang(iuredesk_engine::lang::Lang::Es);
    }
    let (w, h) = flag("--size")
        .and_then(|s| s.split_once('x').and_then(|(a, b)| Some((a.parse::<f32>().ok()?, b.parse::<f32>().ok()?))))
        .unwrap_or((1440.0, 900.0));
    let ppp = flag("--ppp").and_then(|p| p.parse::<f32>().ok()).unwrap_or(1.0).clamp(0.5, 3.0);

    // Miércoles 21 de octubre de 2026, 11:20 UTC (`--at HH:MM` cambia la hora).
    let (hh, mm) = flag("--at")
        .and_then(|t| t.split_once(':').and_then(|(h, m)| Some((h.parse::<u32>().ok()?, m.parse::<u32>().ok()?))))
        .unwrap_or((11, 20));
    let now = Utc.with_ymd_and_hms(2026, 10, 21, hh, mm, 0).single().ok_or("fecha")?;
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    let store = Store::open(dir.path()).map_err(|e| e.to_string())?;
    let onboarding = module == "onboarding" || module == "provider" || module == "manual";
    if !onboarding {
        sample::populate(&store, sample::DEFAULT_SEED, now).map_err(|e| e.to_string())?;
    }
    // `--settings[=sección]`: tres cuentas de ejemplo (Gmail, Microsoft 365 y una IMAP con error).
    let settings =
        args.iter().find_map(|a| a.strip_prefix("--settings")).map(|s| s.trim_start_matches('=').to_string());
    let accounts = if module == "duplicate" || settings.is_some() {
        let st = iuredesk_accounts::AccountStore::at(dir.path().join("accounts.json"));
        let mut list = demo_accounts();
        // `--shared`: buzón compartido de la cuenta de Microsoft 365 (F8.1), justo debajo de ella.
        if args.iter().any(|a| a == "--shared")
            && let Some(i) = list.iter().position(|a| a.id == "m365-laura")
        {
            let mut v = list[i].clone();
            v.id = "m365-laura-shared-1".into();
            v.email = "recepcion@despacho.example.org".into();
            v.display_name = v.email.clone();
            v.shared_of = Some("m365-laura".into());
            list.insert(i + 1, v);
        }
        for a in list {
            st.upsert(a).map_err(|e| e.to_string())?;
        }
        Some(st)
    } else {
        None
    };
    let mut session = Session::new(SessionConfig {
        store: Arc::new(store),
        accounts,
        secrets: Arc::new(MemoryStore::default()),
        prefs_path: None,
        now: Some(now),
        zone: Zone::utc(),
        sample: true,
        sync: None,
        transport: Some(Arc::new(iuredesk_engine::OfflineTransport)),
    })
    .map_err(|e| e.text().en)?;
    session.prefs.theme = if hc {
        ThemePref::HighContrast
    } else if dark {
        ThemePref::Dark
    } else {
        ThemePref::Light
    };
    session.prefs.density = density;
    if let Some(f) = flag("--font") {
        session.prefs.font = f;
    }
    if let Some(p) = flag("--text-scale").and_then(|p| p.parse::<u32>().ok()) {
        session.prefs.text_scale_pct = p;
    }
    session.prefs.crisp_text = args.iter().any(|a| a == "--crisp");
    // UX-27: `--sidebar-color 1f2937`, `--titlebar-color 1e3a8a`.
    let hex = |v: String| {
        let n = u32::from_str_radix(v.trim_start_matches('#'), 16).ok()?;
        Some([(n >> 16) as u8, (n >> 8) as u8, n as u8])
    };
    session.prefs.sidebar_color = flag("--sidebar-color").and_then(hex);
    session.prefs.titlebar_color = flag("--titlebar-color").and_then(hex);
    // UX-28: `--list-color f5f0e6`, `--reading-color 1f2937`.
    session.prefs.list_color = flag("--list-color").and_then(hex);
    session.prefs.reading_color = flag("--reading-color").and_then(hex);
    session.prefs.accent_color = flag("--accent-color").and_then(hex);
    if let Some(sc) = flag("--scheme").and_then(|k| iuredesk_engine::ShortcutScheme::from_key(&k)) {
        session.prefs.scheme = sc;
    }
    // UX-18: columnas plegadas (`--collapse folders,list,reading`); UX-17: `--hide-second-account`.
    if let Some(c) = flag("--collapse") {
        session.prefs.folders_collapsed = c.contains("folders");
        session.prefs.list_collapsed = c.contains("list");
        session.prefs.reading_collapsed = c.contains("reading");
    }
    if args.iter().any(|a| a == "--hide-second-account")
        && let Some(l) = session.account_labels().get(1).cloned()
    {
        session.prefs.hidden_accounts.push(l.id.0);
        session.rebuild_rows();
    }
    // `--ms-org`: Microsoft 365 de una organización con su propio registro (F8.1).
    if args.iter().any(|a| a == "--ms-org") {
        session.prefs.microsoft_org = iuredesk_engine::MicrosoftOrg {
            client_id: "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0".into(),
            tenant: "contoso.com".into(),
        };
    }
    if settings.is_some() {
        use iuredesk_engine::AccountSync;
        session.demo_account_status("gmail-laura", AccountSync::Ready { at: now, backfill: false });
        session.demo_account_status(
            "m365-laura",
            AccountSync::Error {
                text: iuredesk_engine::lang::Text::new(
                    "Microsoft asks you to sign in again.",
                    "Microsoft pide volver a iniciar sesión.",
                ),
                reauth: true,
            },
        );
        session.demo_account_status(
            "imap-despacho",
            AccountSync::Error {
                text: iuredesk_engine::lang::Text::new(
                    "The server rejected the password.",
                    "El servidor rechazó la contraseña.",
                ),
                reauth: false,
            },
        );
    }
    session.module = match module.as_str() {
        "calendar" => Module::Calendar,
        "contacts" => Module::Contacts,
        "notes" => Module::Notes,
        "tasks" => Module::Tasks,
        "assistant" => Module::Assistant,
        "today" => Module::Today,
        _ => Module::Mail,
    };
    // Esperar a que la lista esté lista para elegir el mensaje que se muestra.
    let start = Instant::now();
    while !session.is_idle() && start.elapsed() < Duration::from_secs(30) {
        session.poll();
        std::thread::sleep(Duration::from_millis(10));
    }
    session.poll();
    // F9: `--two-instances`: una segunda instancia de Iurefficient conectada (para «Mi día»).
    if args.iter().any(|a| a == "--two-instances") {
        session.iure_demo_second_instance("notaria.iurefficient.com", "ana@notaria.mx");
        session.poll();
    }
    if session.module == Module::Mail && !onboarding {
        let html = args.iter().any(|a| a == "--html");
        // UX-5: avisos de la propia instancia (`demo.iurefficient.com` en el ejemplo) para la
        // pestaña «Iurefficient» y la cápsula.
        if args.iter().any(|a| a == "--iure-tab") {
            let base = session.rows().first().map(|r| r.id).and_then(|id| session.envelope(id).cloned());
            if let Some(base) = base {
                let notices = [
                    ("[Iurefficient] Ticket #482 asignado: no llega la factura", "t482", 5),
                    ("[Iurefficient] Laura te mencionó en «Contrato marco ACME»", "m17", 25),
                    ("[Iurefficient] Nueva tarea: revisar anexo B del caso 241/2026", "k9", 50),
                ];
                for (subject, key, mins) in notices {
                    let mut env = base.clone();
                    env.id = iuredesk_model::MessageId::UNASSIGNED;
                    env.thread = None;
                    env.remote_id = Some(format!("ux5-{key}"));
                    env.message_id = Some(format!("<{key}@demo.iurefficient.com>"));
                    env.in_reply_to = None;
                    env.references = Vec::new();
                    env.from = vec![iuredesk_model::Mailbox {
                        name: Some("Iurefficient".into()),
                        addr: "noreply@demo.iurefficient.com".into(),
                    }];
                    env.reply_to = Vec::new();
                    env.subject = subject.into();
                    env.preview = "Abre Iurefficient para ver el detalle.".into();
                    env.date = now - chrono::Duration::minutes(mins);
                    env.flags = Default::default();
                    env.has_attachments = false;
                    env.attachments = Vec::new();
                    if let Err(e) = session.store().put_message(env, b"Subject: aviso\r\n\r\nAbre Iurefficient.") {
                        eprintln!("aviso: {e}");
                    }
                }
            }
            session.set_iure_tab();
            session.rebuild_rows();
            let start = Instant::now();
            while !session.is_idle() && start.elapsed() < Duration::from_secs(30) {
                session.poll();
                std::thread::sleep(Duration::from_millis(10));
            }
            session.poll();
        }
        // UX-7: `--emoji` agrega mensajes con emoji en el asunto, el remitente y el texto.
        if args.iter().any(|a| a == "--emoji") {
            let base = session.rows().first().map(|r| r.id).and_then(|id| session.envelope(id).cloned());
            if let Some(base) = base {
                let mails = [
                    ("🔁 Recordatorio semanal: junta de socios", "Agenda del despacho 📅", "e1", 2),
                    ("🚨 Urgente: vence el plazo del caso 241/2026", "Pablo Ríos 🚀", "e2", 12),
                    ("✅ Firmado: contrato marco ACME 📎", "Carmen Brown", "e3", 30),
                    ("🎉 ¡Felicidades por el nuevo cliente! 🥂", "Equipo 💼", "e4", 45),
                ];
                for (subject, name, key, mins) in mails {
                    let mut env = base.clone();
                    env.id = iuredesk_model::MessageId::UNASSIGNED;
                    env.thread = None;
                    env.remote_id = Some(format!("ux7-{key}"));
                    env.message_id = Some(format!("<{key}@emoji.example.org>"));
                    env.in_reply_to = None;
                    env.references = Vec::new();
                    env.from =
                        vec![iuredesk_model::Mailbox { name: Some(name.into()), addr: format!("{key}@example.org") }];
                    env.reply_to = Vec::new();
                    env.subject = subject.into();
                    env.preview = "Hola 👋 te recuerdo lo pendiente ✅ 📎 🔁".into();
                    env.date = now - chrono::Duration::minutes(mins);
                    env.flags = Default::default();
                    env.has_attachments = false;
                    env.attachments = Vec::new();
                    let raw = format!(
                        "From: {name} <{key}@example.org>\r\nSubject: {subject}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHola 👋\r\n\r\nTe recuerdo lo pendiente:\r\n✅ Revisar el anexo B\r\n📎 Adjuntar la firma\r\n🔁 Repetir cada lunes\r\n🚨 Plazo: viernes\r\n\r\nSaludos 🙂\r\n"
                    );
                    if let Err(e) = session.store().put_message(env, raw.as_bytes()) {
                        eprintln!("emoji: {e}");
                    }
                }
            }
            session.rebuild_rows();
            let start = Instant::now();
            while !session.is_idle() && start.elapsed() < Duration::from_secs(30) {
                session.poll();
                std::thread::sleep(Duration::from_millis(10));
            }
            session.poll();
        }
        if let Some(tab) = flag("--tab") {
            let _ = session.run(&format!("mail.category:{tab}"));
            let start = Instant::now();
            while !session.is_idle() && start.elapsed() < Duration::from_secs(30) {
                session.poll();
                std::thread::sleep(Duration::from_millis(10));
            }
            session.poll();
        }
        if let Some(list) = flag("--image-allow") {
            for v in list.split(',') {
                if v.contains('@') {
                    session.allow_images_sender(v);
                } else {
                    session.allow_images_domain(v);
                }
            }
        }
        let rows: Vec<_> = session.rows().iter().take(400).copied().collect();
        let invite = args.iter().any(|a| a == "--invite");
        let with_files = args.iter().any(|a| a == "--attachments" || a == "--attachments-bar");
        let pick = rows
            .iter()
            .find(|r| {
                if with_files {
                    return session
                        .envelope(r.id)
                        .is_some_and(|e| e.attachments.iter().any(|a| a.filename.ends_with(".png")));
                }
                if args.iter().any(|a| a == "--iure-tab") {
                    return session.envelope(r.id).is_some_and(|e| e.subject.starts_with("[Iurefficient] Ticket"));
                }
                if args.iter().any(|a| a == "--emoji") {
                    return session.envelope(r.id).is_some_and(|e| e.subject.starts_with("🔁"));
                }
                if invite {
                    return session.envelope(r.id).is_some_and(|e| e.subject.starts_with("Invitación:"));
                }
                session.envelope(r.id).is_some_and(|e| {
                    if html { e.subject.starts_with("Boletín") } else { e.subject.contains("241/2026") && r.count > 1 }
                })
            })
            .or(rows.get(2))
            .map(|r| r.id);
        // `--secure`: el mensaje elegido llega firmado y cifrado (PGP/MIME) con claves de prueba.
        if args.iter().any(|a| a == "--secure")
            && let (Some(id), Some(c)) = (pick, iuredesk_engine::security::get())
            && let (Ok(raw), Some(env)) = (session.store().get_raw(id), session.envelope(id).cloned())
            && let Some(from) = env.from.first().cloned()
        {
            let _ = c.keys.generate_pgp(from.display(), &from.addr);
            let req = iuredesk_engine::iuredesk_crypto::SealRequest { sign: true, encrypt: true, prefer_smime: false };
            if let Ok(sealed) = c.seal(&raw, std::slice::from_ref(&from.addr), req) {
                let _ = session.store().put_message(env, &sealed);
            }
        }
        if let Some(id) = pick {
            session.request_focus(id);
        }
    }
    let chrome = if args.iter().any(|a| a == "--native-decorations") {
        None
    } else {
        let name = flag("--chrome").unwrap_or_else(|| "adwaita".into());
        Some(WindowChrome::named(&name).ok_or(format!("--chrome desconocido: {name}"))?)
    };
    let mut app =
        DeskApp::new(session, Options { system_fonts: true, no_theme_watch: true, chrome, ..Default::default() });
    // UX-13: `--today-bg color|gradient|image|commons-demo|commons` (`commons` descarga de verdad).
    if let Some(kind) = flag("--today-bg") {
        use iuredesk_engine::today_bg::{Potd, TodayBackground as Bg};
        let png = demo_landscape();
        let credit = Potd {
            date: app.session.today(),
            title: "Paisaje de muestra.jpg".into(),
            artist: "IureDesk".into(),
            license: "CC0".into(),
            page_url: "https://commons.wikimedia.org/wiki/Commons:Picture_of_the_day".into(),
            file: Default::default(),
        };
        match kind.as_str() {
            "color" => app.session.prefs.today_background = Bg::Color { rgb: [0x1e, 0x40, 0xaf] },
            "gradient" => {
                app.session.prefs.today_background = Bg::Gradient { from: [0x1e, 0x3a, 0x8a], to: [0x0f, 0x76, 0x6e] }
            }
            "image" => app.demo_today_background(Bg::Image { path: "muestra.png".into() }, Some((&png, None))),
            "commons-demo" => app.demo_today_background(Bg::Commons, Some((&png, Some(credit)))),
            _ => app.session.prefs.today_background = Bg::Commons,
        }
    }
    // UX-12: Notas solo se ve con IureEditor; las capturas no dependen de lo instalado.
    if module == "notes" || args.iter().any(|a| a == "--note") {
        use iuredesk_engine::iuredesk_integrations::{SisterApp, Suite};
        app.set_suite(Suite::empty().with_app(SisterApp::Editor, "/opt/iureditor/iureditor"));
    }
    // Hitos de IureProject en el calendario: `--milestones` (con el módulo calendario).
    if args.iter().any(|a| a == "--milestones") {
        use iuredesk_engine::iuredesk_integrations::{ProjectOverview, ProjectStatus, ProjectTask, SisterApp, Suite};
        app.set_suite(Suite::empty().with_app(SisterApp::Project, "/opt/iureproject/iureproject"));
        let hito = |uid, name: &str, finish: &str| ProjectTask {
            uid,
            name: name.into(),
            finish: Some(finish.into()),
            percent_complete: 0,
            critical: true,
        };
        let o = ProjectOverview {
            name: "Caso Ramírez".into(),
            upcoming_milestones: vec![
                hito(9, "Audiencia", "2026-10-22T17:00:00"),
                hito(10, "Entrega de pruebas", "2026-10-28T17:00:00"),
            ],
            ..Default::default()
        };
        app.set_projects_for_tests(
            vec!["/casos/Caso Ramírez.iurp".into()],
            vec![ProjectStatus { file: "/casos/Caso Ramírez.iurp".into(), overview: Ok(o) }],
        );
    }
    // El plan de IureProject del caso en el panel de contexto: `--case-plan`.
    if args.iter().any(|a| a == "--case-plan") {
        use iuredesk_engine::iuredesk_integrations::{
            ProjectCase, ProjectOverview, ProjectStatus, ProjectTask, SisterApp, Suite,
        };
        app.set_suite(Suite::empty().with_app(SisterApp::Project, "/opt/iureproject/iureproject"));
        let o = ProjectOverview {
            case: Some(ProjectCase { id: "c-241/2026".into(), number: "241/2026".into(), ..Default::default() }),
            name: "Arrendamiento Altamira".into(),
            percent_complete: 42.5,
            late: 1,
            upcoming_milestones: vec![ProjectTask {
                uid: 9,
                name: "Audiencia".into(),
                finish: Some("2026-11-30T17:00:00".into()),
                percent_complete: 0,
                critical: true,
            }],
            ..Default::default()
        };
        app.set_projects_for_tests(
            vec!["/casos/Arrendamiento Altamira.iurp".into()],
            vec![ProjectStatus { file: "/casos/Arrendamiento Altamira.iurp".into(), overview: Ok(o) }],
        );
    }
    // «Correo → tarea del plan» (IureProject): `--project-task`.
    if args.iter().any(|a| a == "--project-task") {
        use iuredesk_engine::iuredesk_integrations::{SisterApp, Suite};
        app.set_suite(Suite::empty().with_app(SisterApp::Project, "/opt/iureproject/iureproject"));
        app.set_projects_for_tests(vec!["/casos/Caso Ramírez.iurp".into(), "/casos/Mudanza.iurp".into()], vec![]);
    }
    // F1.2: `--sig-logo`: firma con logotipo en la primera identidad y en la cuenta del despacho.
    if args.iter().any(|a| a == "--sig-logo") {
        let logo = image::RgbaImage::from_fn(360, 90, |x, y| {
            let inside = |cx: i32, cy: i32, r: i32| (x as i32 - cx).pow(2) + (y as i32 - cy).pow(2) <= r * r;
            if inside(45, 45, 36) || ((95..350).contains(&x) && (30..42).contains(&y)) {
                image::Rgba([30, 90, 170, 255])
            } else if (95..280).contains(&x) && (52..60).contains(&y) {
                image::Rgba([150, 160, 175, 255])
            } else {
                image::Rgba([0, 0, 0, 0])
            }
        });
        let mut png = Vec::new();
        let _ = logo.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png);
        let mut emails: Vec<String> = app.session.identities().into_iter().map(|(_, i)| i.email).take(1).collect();
        emails.push("laura@despacho.example.org".into());
        if let Ok(md) = app.session.add_signature_image("despacho.png", &png) {
            for e in emails {
                app.session.set_signature_markdown(
                    &e,
                    &format!("**Laura Méndez**  \nDespacho Méndez · Abogados  \n+52 55 5555 0100\n\n{md}\n"),
                );
            }
        }
    }
    if args.iter().any(|a| a == "--compose") {
        // `--secure`: clave propia y de los destinatarios (Autocrypt mutuo) → «Cifrar» se enciende.
        if args.iter().any(|a| a == "--secure")
            && let Some(c) = iuredesk_engine::security::get()
        {
            use iuredesk_engine::iuredesk_crypto::{autocrypt::PreferEncrypt, keystore::KeySource, openpgp};
            if let Some((_, me)) = app.session.identities().first() {
                let _ = c.keys.generate_pgp(&me.name, &me.email);
            }
            for a in ["carmen.brown@example.net", "pablo@despacho.example.org"] {
                if let Ok(k) = openpgp::generate("", a, "x") {
                    let _ = c.keys.learn(
                        a,
                        &k.to_public_key(),
                        KeySource::Autocrypt,
                        PreferEncrypt::Mutual,
                        chrono::Utc::now(),
                    );
                }
            }
        }
        app.demo_compose();
        // `--compose-image`: una imagen dentro del texto («Insertar imagen…»).
        if args.iter().any(|a| a == "--compose-image") {
            let png = dir.path().join("plano-del-local.png");
            let img = image::RgbaImage::from_fn(520, 220, |x, y| {
                if x < 6 || y < 6 || x > 513 || y > 213 || (x > 180 && x < 186) || (y > 110 && y < 116 && x < 300) {
                    image::Rgba([40, 60, 90, 255])
                } else {
                    image::Rgba([235, 240, 248, 255])
                }
            });
            if img.save(&png).is_ok() {
                app.composer_insert_image(&png);
            }
        }
    }
    // UX-28: `--contact-photos`: fotos de prueba (degradados) para la mitad de los contactos.
    if args.iter().any(|a| a == "--contact-photos") {
        let contacts: Vec<_> = app.session.contacts().iter().filter(|c| !c.emails.is_empty()).cloned().collect();
        for (k, mut c) in contacts.into_iter().enumerate().filter(|(k, _)| k % 2 == 0) {
            let base = [(40 + 37 * k % 200) as u8, 120, (220usize.saturating_sub(13 * k) % 256) as u8];
            let img = image::RgbaImage::from_fn(160, 120, |x, y| {
                image::Rgba([
                    base[0].saturating_add((x / 4) as u8),
                    base[1].saturating_add((y / 3) as u8),
                    base[2],
                    255,
                ])
            });
            let mut png = Vec::new();
            let _ = image::DynamicImage::ImageRgba8(img)
                .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png);
            if let Ok(h) = app.session.store().blobs().put(&png) {
                c.photo = Some(h);
                let _ = app.session.save_contact_edit(c);
            }
        }
    }
    if args.iter().any(|a| a == "--send-warning") {
        app.demo_send_warning();
    }
    if args.iter().any(|a| a == "--draft") {
        app.demo_reopen_draft();
    }
    // UX-6: `--notes-dir RUTA` escribe las notas como Markdown en esa carpeta (la cabecera de la
    // nota muestra su archivo); `--task-editor` abre el editor de una tarea con vencimiento.
    if let Some(d) = flag("--notes-dir") {
        let _ = std::fs::create_dir_all(&d);
        app.session.notes_fs_for_tests(std::path::PathBuf::from(d), Duration::from_millis(50));
        app.session.notes_fs_flush(Duration::from_secs(10));
        app.session.notes_fs_flush(Duration::from_secs(10));
    }
    if args.iter().any(|a| a == "--note") {
        let dir = flag("--notes-dir").map(std::path::PathBuf::from).unwrap_or_else(|| {
            let d = std::env::temp_dir().join(format!("iuredesk-note-shot-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            d
        });
        let _ = std::fs::create_dir_all(dir.join("img"));
        let _ = demo_image().save(dir.join("img").join("sello.png"));
        if flag("--notes-dir").is_none() {
            app.session.notes_fs_for_tests(dir.clone(), Duration::from_millis(50));
        }
        let _ = app.session.new_note();
        if let Some(id) = app.session.note_focus() {
            let _ = app.session.save_note(id, "Reunión con Altamira", DEMO_NOTE);
            app.session.module = Module::Notes;
        }
        app.session.notes_fs_flush(Duration::from_secs(10));
        app.session.notes_fs_flush(Duration::from_secs(10));
    }
    // UX-31: `--recorded-meeting` simula una reunión de una cita ya grabada (con `--notes-dir`, la carpeta
    // «Reuniones/…» con minuta, resumen y transcripción).
    if args.iter().any(|a| a == "--recorded-meeting") {
        use iuredesk_engine::iuredesk_integrations::{DocKind, GeneratedDoc};
        let from = app.session.zone().day_start(app.session.today());
        let occ = app
            .session
            .visible_occurrences(from, from + chrono::Duration::days(1))
            .into_iter()
            .find(|o| o.summary == "Comité de socios");
        if let Some(occ) = occ {
            let meeting = app.meeting_for_tests(&occ);
            let doc =
                |kind, content: &str| GeneratedDoc { kind, path: "/tmp/reunion.md".into(), content: content.into() };
            app.meeting_transcript_for_tests(&iuredesk_engine::suite::MeetingResult {
                title: occ.summary.clone(),
                text: "[00:00:01] Laura: Buenos días a todos.\n[00:00:09] Pablo: Revisemos el presupuesto del trimestre.\n[00:02:41] Laura: El caso Ramírez necesita un perito.".into(),
                audio: "/home/laura/Grabaciones/2026-10-21 09-00 Comité de socios.wav".into(),
                open_link: Some("iuretranscribe://open?path=%2Fhome%2Flaura%2FGrabaciones%2Freunion.wav".into()),
                summary: Some(doc(DocKind::Summary, "Se revisó el presupuesto del trimestre.")),
                minutes: Some(doc(
                    DocKind::Minutes,
                    "## Acuerdos\n\n- Contratar perito para el caso Ramírez.\n- Enviar propuesta a Altamira el viernes.",
                )),
                docs_problem: None,
                meeting,
            });
            app.session.notes_fs_flush(Duration::from_secs(10));
            app.session.notes_fs_flush(Duration::from_secs(10));
            // S1.17: `--transcript`: abierta la transcripción (en vez de la minuta).
            if args.iter().any(|a| a == "--transcript")
                && let Some(n) = app.session.notes().into_iter().find(|n| n.title.starts_with("Transcripción"))
            {
                app.session.set_note_focus(Some(n.id));
            }
        }
    }
    if args.iter().any(|a| a == "--task-editor") {
        let lists = app.session.task_lists();
        let pick_task = lists
            .iter()
            .filter(|l| !app.session.is_iure_task(l.id))
            .flat_map(|l| app.session.tasks(l.id))
            .find(|t| t.due.is_some() && !t.is_done() && t.priority > 0)
            .or_else(|| lists.iter().flat_map(|l| app.session.tasks(l.id)).find(|t| !t.is_done()));
        if let Some(t) = pick_task {
            app.demo_task_editor(t.id);
        }
    }
    // UX-10: editor de contactos (el primero de la lista, o uno nuevo con `=new`).
    if let Some(a) = args.iter().find(|a| a.starts_with("--contact-editor")) {
        let id = if a.ends_with("=new") { None } else { app.session.contacts().first().map(|c| c.id) };
        app.demo_contact_editor(id);
    }
    // F5.1: `--contact-group[=edit]`: un grupo de contactos en Contactos (y en su editor).
    if let Some(a) = args.iter().find(|a| a.starts_with("--contact-group")) {
        app.demo_contact_group(a.ends_with("=edit"));
    }
    if module == "provider" {
        app.demo_provider_step("laura.mendez@gmail.com");
    } else if module == "manual" {
        app.demo_manual_step("ellaguno@confiabilidad.com.mx");
        // `--exchange`: el formulario con «Exchange» elegido (F8.2).
        if args.iter().any(|a| a == "--exchange")
            && let Some(m) = app.session.wizard.as_mut().and_then(|w| w.manual.as_mut())
        {
            m.set_protocol(iuredesk_model::account::Protocol::Ews);
            m.incoming.host = "correo.confiabilidad.com.mx".into();
            m.incoming.username = "CONFIABILIDAD\\ellaguno".into();
        }
    } else if module == "duplicate" {
        app.demo_duplicate_step("Laura.Mendez@gmail.com");
    } else if module == "onboarding" {
        app.demo_email_step("laura@despacho.example.org", "Laura Méndez");
    }
    if args.iter().any(|a| a == "--month") {
        app.set_calendar_month();
    }
    if let Some(v) = flag("--view") {
        app.set_calendar_view(&v);
    }
    if args.iter().any(|a| a == "--editor") {
        app.demo_event_editor();
    }
    if args.iter().any(|a| a == "--google-description") {
        app.demo_google_description();
    }
    // UX-11: cita nueva con invitados y videollamada (`=email`: invitaciones por correo).
    if let Some(a) = args.iter().find(|a| a.starts_with("--meeting")) {
        app.demo_new_meeting(!a.ends_with("=email"));
    }
    if !args.iter().any(|a| a == "--reminders") {
        app.dismiss_reminders();
    }
    // UX-15: clima con datos fijos y «Mi día» personalizándose.
    if args.iter().any(|a| a == "--weather") {
        app.demo_weather();
    }
    if args.iter().any(|a| a == "--no-ai") {
        app.demo_no_ai();
    }
    if args.iter().any(|a| a == "--today-edit") {
        app.demo_today_edit();
    }
    if let Some(what) = flag("--ai") {
        app.demo_assistant(&what);
    }
    let import_dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    if args.iter().any(|a| a == "--import") {
        use iuredesk_engine::iuredesk_import::{DetectedSource, SourceKind};
        let mbox = import_dir.path().join("Clientes 2025.mbox");
        std::fs::write(&mbox, "From a@example.com Mon Oct 20 10:00:00 2026\nSubject: Uno\n\nHola\n")
            .map_err(|e| e.to_string())?;
        let home = PathBuf::from("/home/laura");
        app.demo_import(
            vec![
                DetectedSource {
                    kind: SourceKind::ThunderbirdProfile,
                    path: home.join(".thunderbird/x1y2z3.default-release"),
                    label: "Thunderbird — default-release".into(),
                    bytes: 1_843_200_000,
                },
                DetectedSource {
                    kind: SourceKind::OutlookPst,
                    path: home.join("Documentos/Outlook/archivo2024.pst"),
                    label: "archivo2024.pst".into(),
                    bytes: 734_003_200,
                },
            ],
            vec![home.join(".thunderbird/x1y2z3.default-release"), mbox],
        );
    }
    // UX-28: `--quick-steps`: dos pasos rápidos de ejemplo.
    if args.iter().any(|a| a == "--quick-steps") {
        use iuredesk_engine::quick_steps::{QuickStep, StepAction};
        let archive = app
            .session
            .account_labels()
            .first()
            .map(|l| l.id)
            .and_then(|a| app.session.folders_of(a).into_iter().find(|f| f.name == "Clientes").map(|f| f.id.get()));
        app.session.set_quick_steps(vec![
            QuickStep { name: "Hecho".into(), actions: vec![StepAction::MarkRead, StepAction::Archive] },
            QuickStep {
                name: "Para el cliente".into(),
                actions: vec![StepAction::Flag].into_iter().chain(archive.map(StepAction::Move)).collect(),
            },
        ]);
    }
    if let Some(s) = &settings {
        let edit = args.iter().any(|a| a == "--edit-account").then_some("imap-despacho");
        app.demo_settings(s, edit);
    }
    // F5.3: reglas, posponer, etiquetas y «Solo Iurefficient».
    if args.iter().any(|a| a == "--labels") {
        app.demo_labels();
    }
    if let Some(r) = flag("--rules") {
        app.demo_rules(&r);
    }
    if args.iter().any(|a| a == "--snooze") {
        app.demo_snooze();
    }
    if args.iter().any(|a| a == "--iure-only") {
        app.session.set_iure_only(true);
    }
    if let Some(q) = args.iter().find_map(|a| a.strip_prefix("--palette")) {
        app.palette.open_with(q.strip_prefix('=').unwrap_or(""));
    }
    // S1.4: `--recording` muestra la barra de una grabación en curso.
    if args.iter().any(|a| a == "--recording") {
        use iuredesk_engine::iuredesk_integrations::{SisterApp, Suite};
        app.set_suite(Suite::empty().with_app(SisterApp::Transcribe, "/opt/iuretranscribe/iuretranscribe"));
        app.set_recording_for_tests("Comité de socios", 724.0);
    }
    // S1.5: `--files` muestra Archivos con una unidad de IureDav de ejemplo.
    if args.iter().any(|a| a == "--files") {
        use iuredesk_engine::iuredesk_integrations::{DavMount, SisterApp, Suite};
        let root = std::env::temp_dir().join(format!("iuredesk-files-shot-{}", std::process::id()));
        let _ = std::fs::create_dir_all(root.join("Casos 2026"));
        let _ = std::fs::create_dir_all(root.join("Plantillas"));
        for (name, size) in
            [("Contrato de prestación.pdf", 182_000), ("Minuta 21-10.md", 4_200), ("Honorarios.xlsx", 23_000)]
        {
            let _ = std::fs::write(root.join(name), vec![b'x'; size]);
        }
        let m = DavMount {
            id: "despacho".into(),
            name: "Despacho".into(),
            url: "https://dav.example.com/".into(),
            user: "ana".into(),
            mount_point: root.to_string_lossy().into_owned(),
            mounted: true,
            writable: true,
        };
        let m2 = DavMount { id: "archivo".into(), name: "Archivo histórico".into(), mounted: false, ..m.clone() };
        app.set_suite(
            Suite::empty()
                .with_app(SisterApp::Dav, "/opt/iuredav/iuredav-app")
                .with_mounts(move || vec![m.clone(), m2.clone()]),
        );
        app.session.module = Module::Files;
    }
    // S1.6: `--projects` muestra la tarjeta «Proyectos» de Mi día con dos planes de ejemplo.
    if args.iter().any(|a| a == "--projects") {
        use iuredesk_engine::iuredesk_integrations::{ProjectOverview, ProjectStatus, ProjectTask, SisterApp, Suite};
        app.set_suite(Suite::empty().with_app(SisterApp::Project, "/opt/iureproject/iureproject"));
        let t = |name: &str, finish: &str| ProjectTask {
            uid: 1,
            name: name.into(),
            finish: Some(finish.into()),
            percent_complete: 30,
            critical: true,
        };
        let a = ProjectOverview {
            name: "Caso Altamira".into(),
            percent_complete: 42.0,
            late: 2,
            late_tasks: vec![
                t("Peritaje contable", "2026-10-14T17:00:00"),
                t("Pruebas documentales", "2026-10-18T17:00:00"),
            ],
            upcoming_milestones: vec![t("Audiencia", "2026-11-30T10:00:00")],
            ..Default::default()
        };
        let b = ProjectOverview {
            name: "Migración de expedientes".into(),
            percent_complete: 78.0,
            upcoming_milestones: vec![t("Entrega final", "2026-11-05T17:00:00")],
            ..Default::default()
        };
        app.set_projects_for_tests(
            vec!["/casos/altamira.iurp".into(), "/proyectos/migracion.iurp".into()],
            vec![
                ProjectStatus { file: "/casos/altamira.iurp".into(), overview: Ok(a) },
                ProjectStatus { file: "/proyectos/migracion.iurp".into(), overview: Ok(b) },
            ],
        );
        app.session.module = Module::Today;
    }
    // UX-3
    if args.iter().any(|a| a == "--context-collapsed") {
        app.session.prefs.context_collapsed = true;
    }
    if args.iter().any(|a| a == "--strip") {
        app.session.prefs.context_layout = iuredesk_engine::ContextLayout::Strip;
    }
    let reader = args.iter().any(|a| a == "--reader");
    let focus = args.iter().any(|a| a == "--focus");

    let mut harness = Harness::builder()
        .with_size(vec2(w, h))
        .with_pixels_per_point(ppp)
        .with_accessibility_check(false)
        .allow_missing_glyphs()
        .build_ui_state(
            |ui, app: &mut DeskApp| {
                let full = ui.ctx().content_rect();
                ui.scope_builder(egui::UiBuilder::new().max_rect(full), |ui| {
                    ui.set_clip_rect(full);
                    app.ui(ui);
                });
            },
            app,
        );
    // Hasta que no quede trabajo de fondo (cuerpos, conversaciones, HTML).
    let start = Instant::now();
    let mut quiet = 0;
    while start.elapsed() < Duration::from_secs(90) {
        harness.run_steps(1);
        if harness.state().is_settled() {
            quiet += 1;
            if quiet > 6 {
                break;
            }
        } else {
            quiet = 0;
            std::thread::sleep(Duration::from_millis(15));
        }
    }
    harness.run_steps(2);
    // UX-3: con la lista ya cargada, abrir la ventana de lectura o el modo enfocado.
    let later = |h: &mut Harness<'_, DeskApp>| {
        let start = Instant::now();
        let mut quiet = 0;
        while start.elapsed() < Duration::from_secs(60) {
            h.run_steps(1);
            if h.state().is_settled() {
                quiet += 1;
                if quiet > 6 {
                    break;
                }
            } else {
                quiet = 0;
                std::thread::sleep(Duration::from_millis(15));
            }
        }
        h.run_steps(2);
    };
    if reader {
        harness.state_mut().demo_reader_window();
        later(&mut harness);
    }
    if focus {
        let ctx = harness.ctx.clone();
        harness.state_mut().run(&ctx, "view.reading_focus");
        later(&mut harness);
    }
    if args.iter().any(|a| a == "--attachments-menu") {
        use egui_kittest::kittest::Queryable;
        if let Some(n) = harness.query_all_by_label_contains("Adjunto ").next() {
            n.click_secondary();
        }
        later(&mut harness);
    }
    // `--attachments-bar`: el menú «📎 N adjuntos» de la barra del mensaje, abierto.
    if args.iter().any(|a| a == "--attachments-bar") {
        use egui_kittest::kittest::{NodeT, Queryable};
        if let Some(n) = harness
            .query_all_by_label_contains(" adjunto")
            .find(|n| n.accesskit_node().label().is_some_and(|l| !l.starts_with("Adjunto ")))
        {
            n.click();
        }
        later(&mut harness);
    }
    // `--kb-reply`: P.17, las respuestas sugeridas de la base de conocimiento en el panel.
    if args.iter().any(|a| a == "--kb-reply") {
        let ctx = harness.ctx.clone();
        harness.state_mut().run(&ctx, "iure.kb_reply");
        later(&mut harness);
    }
    if args.iter().any(|a| a == "--project-task") {
        let ctx = harness.ctx.clone();
        harness.state_mut().run(&ctx, "suite.project_task");
        later(&mut harness);
    }
    // `--bulk`: tres correos marcados con sus casillas (barra de acciones en lote).
    if args.iter().any(|a| a == "--bulk") {
        use egui_kittest::kittest::{NodeT, Queryable};
        for n in [0usize, 1, 3] {
            let node = harness
                .query_all_by_role(egui::accesskit::Role::CheckBox)
                .filter(|c| c.accesskit_node().label().is_some_and(|l| l.starts_with("Seleccionar")))
                .nth(n);
            if let Some(node) = node {
                node.click();
            }
            later(&mut harness);
        }
    }
    // UX-26: `--shortcuts` abre la hoja de atajos (con `--scheme gmail`, los de Gmail).
    if args.iter().any(|a| a == "--shortcuts") {
        let ctx = harness.ctx.clone();
        harness.state_mut().run(&ctx, "help.shortcuts");
        later(&mut harness);
    }
    // UX-25: `--hover-row` pone el ratón sobre la tercera fila (sus iconos en lugar de la fecha).
    if args.iter().any(|a| a == "--hover-row") {
        use egui_kittest::kittest::{NodeT, Queryable};
        let label = harness
            .query_all_by_role(egui::accesskit::Role::CheckBox)
            .filter_map(|c| c.accesskit_node().label().map(|l| l.to_string()))
            .filter(|l| l.starts_with("Select ") || l.starts_with("Seleccionar "))
            .nth(2);
        if let Some(l) = label {
            let l = l.trim_start_matches("Seleccionar ").trim_start_matches("Select ").to_string();
            if let Some(n) = harness.query_by_label(&l) {
                let at = n.rect().center();
                harness.event(egui::Event::PointerMoved(at));
            }
        }
        later(&mut harness);
    }
    // UX-24: `--person-card` abre la tarjeta del remitente del mensaje abierto.
    if args.iter().any(|a| a == "--person-card") {
        use egui_kittest::kittest::Queryable;
        if let Some(node) = harness.query_all_by_label_contains("Contact card for").next() {
            node.click();
        } else if let Some(node) = harness.query_all_by_label_contains("Tarjeta de contacto de").next() {
            node.click();
        }
        later(&mut harness);
    }
    // S1.12: `--note-edit` muestra la nota en el DocEditor (Markdown con estilo al teclear).
    if args.iter().any(|a| a == "--note-edit") {
        let ctx = harness.ctx.clone();
        harness.state_mut().run(&ctx, "notes.toggle_edit");
        later(&mut harness);
    }
    // S1.20: menú, editor y visor de diagramas.
    let diagram_flag = |f: &str| args.iter().any(|a| a == f);
    if diagram_flag("--diagram-menu") || diagram_flag("--diagram-editor") || diagram_flag("--diagram-viewer") {
        use egui_kittest::kittest::Queryable;
        harness.state_mut().click_note_mermaid(0);
        later(&mut harness);
        let item = if diagram_flag("--diagram-editor") {
            Some(pick_label("Edit code…", "Editar código…"))
        } else if diagram_flag("--diagram-viewer") {
            Some(pick_label("View larger", "Ver en grande"))
        } else {
            None
        };
        if let Some(label) = item
            && let Some(n) = harness.query_by_label(label)
        {
            n.click();
            later(&mut harness);
        }
        if diagram_flag("--diagram-editor") {
            harness.state_mut().set_diagram_code("graph LR; Propuesta --> Firma --> Audiencia\n  Firma -->");
            later(&mut harness);
        }
    }
    // F5.4: `--keys`: la ventana de claves con dos contactos (uno con la huella comprobada).
    if diagram_flag("--keys")
        && let Some(c) = iuredesk_engine::security::get()
    {
        use iuredesk_engine::iuredesk_crypto::{autocrypt::PreferEncrypt, keystore::KeySource, openpgp};
        for (i, a) in ["carmen.brown@example.net", "pablo@despacho.example.org"].iter().enumerate() {
            if let Ok(k) = openpgp::generate("", a, "x") {
                let pk = k.to_public_key();
                let _ = c.keys.learn(a, &pk, KeySource::Autocrypt, PreferEncrypt::Mutual, chrono::Utc::now());
                if i == 0 {
                    let _ = c.keys.set_verified(a, &openpgp::fingerprint(&pk), true);
                }
            }
        }
        let ctx = harness.ctx.clone();
        harness.state_mut().run(&ctx, "security.keys");
        later(&mut harness);
    }
    // F2.4: `--editor --date-picker`: el mes desplegado junto a la fecha de inicio.
    if diagram_flag("--date-picker") {
        use egui_kittest::kittest::Queryable;
        let found = harness.query_all_by_label(pick_label("Choose a date", "Elegir fecha")).next().map(|n| n.click());
        if found.is_some() {
            later(&mut harness);
        }
    }
    // UX-37: `--click X,Y` hace clic ahí antes de la captura (p. ej. para dejar el cursor del
    // redactor sobre un texto con formato) y `--keys N` pulsa N veces la flecha derecha.
    if let Some((x, y)) = flag("--click").and_then(|v| {
        let (x, y) = v.split_once(',')?;
        Some((x.trim().parse::<f32>().ok()?, y.trim().parse::<f32>().ok()?))
    }) {
        let p = egui::pos2(x, y);
        harness.event(egui::Event::PointerMoved(p));
        for pressed in [true, false] {
            harness.event(egui::Event::PointerButton {
                pos: p,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
        }
        later(&mut harness);
        for _ in 0..flag("--keys").and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(200) {
            harness.key_press(egui::Key::ArrowRight);
            harness.run_steps(2);
        }
        later(&mut harness);
    }
    let mut image = harness.render()?;
    if let Some(ch) = flag("--crop-height").and_then(|v| v.parse::<u32>().ok()) {
        let (iw, ih) = image.dimensions();
        image = image::imageops::crop_imm(&image, 0, 0, iw, ch.clamp(1, ih)).to_image();
    }
    image.save(&out).map_err(|e| e.to_string())?;
    println!("{out}");
    Ok(())
}

/// UX-8: nota de ejemplo con todo lo que pinta la vista previa.
const DEMO_NOTE: &str = "Acuerdos de la **reunión del 21 de octubre** con *Altamira Legal*. \
Expediente: [caso 241/2026](https://iurefficient.com/casos/241).
Honorarios: $h \\cdot \\frac{3}{4}$ del total; ver [[Contrato Altamira]] y <mark>confirmar la fecha</mark>.

![Sello del despacho](img/sello.png)

> [!MINDMAP|right] Estrategia del caso
> - Análisis
>   - Contrato
>   - Pruebas
> - Negociación
> - Audiencia
>   - Testigos

## Pendientes

- [x] Enviar propuesta de honorarios
- [ ] Revisar el contrato de arrendamiento
- [ ] Agendar la firma con el notario

## Honorarios

| Concepto | Horas | Importe |
|---|---:|---:|
| Revisión de contrato | 6 | $9,000 |
| Audiencia | 3 | $6,000 |
| **Total** | **9** | **$15,000** |

> El cliente prefiere llamadas por la mañana y ~~fax~~ correo para todo lo demás.

```rust
fn honorarios(horas: u32) -> u32 {
    horas * 1_500
}
```

```mermaid
graph LR; Propuesta --> Firma --> Audiencia
```

```mermaid
gantt
    title Plan
    dateFormat YYYY-MM-DD
    section Fase 1
    Tarea A :a1, 2024-01-01, 7d
    Tarea B :after a1, 5d
```

Interés moratorio: $i = r \\cdot t$ (ver nota[^1]).

[^1]: Cláusula 7 del contrato de prestación de servicios.
";

/// Paisaje dibujado aquí (cielo, sol y colinas) para las capturas del fondo: sin activos ajenos.
fn demo_landscape() -> Vec<u8> {
    let (w, h) = (1600u32, 1000u32);
    let img = image::RgbaImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
        let hill1 = 0.70 + 0.06 * (fx * 6.0).sin();
        let hill2 = 0.80 + 0.05 * (fx * 9.0 + 1.0).cos();
        let sun = ((fx - 0.72).powi(2) + (fy - 0.38).powi(2)).sqrt();
        let px = if fy > hill2 {
            [0x1f, 0x4d, 0x2e]
        } else if fy > hill1 {
            [0x2f, 0x6b, 0x3f]
        } else if sun < 0.07 {
            [0xff, 0xd2, 0x7a]
        } else {
            let t = fy / hill1;
            [
                (0x3b as f32 + t * 0xb0 as f32) as u8,
                (0x6e as f32 + t * 0x60 as f32) as u8,
                (0xc9 as f32 - t * 0x30 as f32) as u8,
            ]
        };
        image::Rgba([px[0], px[1], px[2], 255])
    });
    let mut out = Vec::new();
    let _ = img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png);
    out
}

/// Imagen local de la nota de ejemplo (dibujada aquí: sin activos de terceros).
fn demo_image() -> image::RgbaImage {
    image::RgbaImage::from_fn(240, 64, |x, y| {
        let (cx, cy) = (32.0f32, 32.0f32);
        let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
        if d < 26.0 && d > 20.0 {
            image::Rgba([0x1a, 0x5f, 0xb4, 255])
        } else if d <= 20.0 {
            image::Rgba([0xdb, 0xe8, 0xf7, 255])
        } else {
            let t = (x as f32 / 240.0 * 60.0) as u8;
            image::Rgba([0x1a + t, 0x5f + t / 2, 0xb4, 255])
        }
    })
}

/// Texto de la interfaz en el idioma activo (para buscar botones en las capturas).
fn pick_label(en: &'static str, es: &'static str) -> &'static str {
    iuredesk_ui::iurefficient_ui::pick(en, es)
}
