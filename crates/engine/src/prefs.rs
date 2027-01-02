//! Preferencias de la interfaz (tema, densidad, atajos, conversaciones), guardadas como JSON en la
//! carpeta de configuración (`~/.config/iuredesk/prefs.json`). Un archivo dañado o de otra versión
//! nunca impide arrancar: se usan los valores por omisión.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Tamaño máximo del archivo de preferencias.
const MAX_PREFS_BYTES: u64 = 256 * 1024;

/// Tema elegido.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePref {
    /// Sigue al escritorio (portal XDG en Linux).
    #[default]
    System,
    Light,
    Dark,
    HighContrast,
}

impl ThemePref {
    pub const ALL: [ThemePref; 4] = [ThemePref::System, ThemePref::Light, ThemePref::Dark, ThemePref::HighContrast];

    pub fn key(self) -> &'static str {
        match self {
            ThemePref::System => "system",
            ThemePref::Light => "light",
            ThemePref::Dark => "dark",
            ThemePref::HighContrast => "high_contrast",
        }
    }

    pub fn from_key(s: &str) -> Option<ThemePref> {
        ThemePref::ALL.into_iter().find(|t| t.key() == s)
    }
}

/// Densidad de listas y controles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DensityPref {
    Comfortable,
    #[default]
    Compact,
    /// Filas de 22 px, una línea, columnas (más denso que Outlook).
    Dense,
}

impl DensityPref {
    pub const ALL: [DensityPref; 3] = [DensityPref::Comfortable, DensityPref::Compact, DensityPref::Dense];

    pub fn key(self) -> &'static str {
        match self {
            DensityPref::Comfortable => "comfortable",
            DensityPref::Compact => "compact",
            DensityPref::Dense => "dense",
        }
    }

    pub fn from_key(s: &str) -> Option<DensityPref> {
        DensityPref::ALL.into_iter().find(|d| d.key() == s)
    }
}

/// Esquema de atajos de teclado, para que nadie tenga que reaprender (PLAN.md §6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutScheme {
    #[default]
    Outlook,
    Gmail,
    AppleMail,
}

impl ShortcutScheme {
    pub const ALL: [ShortcutScheme; 3] = [ShortcutScheme::Outlook, ShortcutScheme::Gmail, ShortcutScheme::AppleMail];

    pub fn key(self) -> &'static str {
        match self {
            ShortcutScheme::Outlook => "outlook",
            ShortcutScheme::Gmail => "gmail",
            ShortcutScheme::AppleMail => "apple_mail",
        }
    }

    pub fn from_key(s: &str) -> Option<ShortcutScheme> {
        ShortcutScheme::ALL.into_iter().find(|d| d.key() == s)
    }

    /// Nombre para mostrar (marcas de terceros solo como texto descriptivo).
    pub fn label(self) -> &'static str {
        match self {
            ShortcutScheme::Outlook => "Outlook",
            ShortcutScheme::Gmail => "Gmail",
            ShortcutScheme::AppleMail => "Apple Mail",
        }
    }
}

/// Qué se ve al abrir IureDesk (F6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartPref {
    /// «Mi día»: el resumen del día.
    #[default]
    Today,
    /// Donde se dejó la última vez (módulo y carpeta).
    LastPlace,
}

/// Español e inglés (los diccionarios que se buscan si nadie dijo otra cosa).
pub fn default_spell_languages() -> Vec<String> {
    vec!["es".into(), "en".into()]
}

fn yes() -> bool {
    true
}

/// F8.1: inicio de sesión con Microsoft de la propia organización. Hay empresas que registran
/// IureDesk en su Entra (app de un solo inquilino) o exigen su inquilino: aquí van su *client id*
/// y su inquilino. Vacíos = los de esta compilación y `common`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MicrosoftOrg {
    /// *Client id* (Id. de aplicación) registrado por la organización.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    /// Inquilino: GUID, dominio verificado (`contoso.com`) u `organizations`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tenant: String,
}

impl MicrosoftOrg {
    pub fn is_empty(&self) -> bool {
        self.client_id.trim().is_empty() && self.tenant.trim().is_empty()
    }

    /// Valida lo escrito; devuelve la versión recortada o por qué no sirve (en lenguaje humano).
    pub fn validated(client_id: &str, tenant: &str) -> Result<MicrosoftOrg, crate::Text> {
        let client_id = client_id.trim();
        let tenant = tenant.trim().to_ascii_lowercase();
        let id_ok = client_id.is_empty()
            || (client_id.len() <= 64 && client_id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'));
        if !id_ok {
            return Err(crate::Text::new(
                "The application (client) id looks like 00000000-0000-0000-0000-000000000000. Copy it from the app's page in Microsoft Entra.",
                "El Id. de aplicación (cliente) tiene la forma 00000000-0000-0000-0000-000000000000. Cópialo de la página de la app en Microsoft Entra.",
            ));
        }
        let tenant_ok =
            tenant.len() <= 128 && tenant.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
        if !tenant_ok {
            return Err(crate::Text::new(
                "The organization must be its tenant id (00000000-…) or its domain, like contoso.com.",
                "La organización debe ser su Id. de inquilino (00000000-…) o su dominio, como contoso.com.",
            ));
        }
        Ok(MicrosoftOrg { client_id: client_id.to_string(), tenant })
    }

    /// Ajustes OAuth que resultan (lo vacío se deja a la compilación o al entorno).
    pub fn oauth_settings(&self) -> iuredesk_oauth::OAuthSettings {
        use iuredesk_oauth::{ClientCredentials, MicrosoftTenant};
        let id = self.client_id.trim();
        iuredesk_oauth::OAuthSettings {
            google: None,
            microsoft: (!id.is_empty()).then(|| ClientCredentials::new(id, None)),
            microsoft_tenant: match self.tenant.trim() {
                "" | "common" => MicrosoftTenant::Common,
                "organizations" => MicrosoftTenant::Organizations,
                "consumers" => MicrosoftTenant::Consumers,
                t => MicrosoftTenant::Id(t.to_string()),
            },
        }
    }
}

/// Preferencias persistidas.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prefs {
    #[serde(default)]
    pub theme: ThemePref,
    #[serde(default)]
    pub density: DensityPref,
    #[serde(default)]
    pub scheme: ShortcutScheme,
    /// Agrupar la lista por conversación.
    #[serde(default = "yes")]
    pub conversations: bool,
    /// Idioma de la interfaz (`es`/`en`); `None` = el del sistema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lang: Option<String>,
    /// Mostrar el panel «Hoy» al pie de las carpetas.
    #[serde(default = "yes")]
    pub show_today: bool,
    /// Marcar como leído al abrir un mensaje.
    #[serde(default = "yes")]
    pub mark_read_on_open: bool,
    /// Espera antes de marcar como leído (ms): repasar la lista con las flechas no marca nada.
    #[serde(default = "default_read_delay")]
    pub mark_read_delay_ms: u32,
    /// Ventana para deshacer un envío (segundos, 0–30).
    #[serde(default = "default_undo_send")]
    pub send_undo_secs: u32,
    /// Avisar con una notificación del escritorio cuando llega correo.
    #[serde(default = "yes")]
    pub notify_new_mail: bool,
    /// R1.2: icono en la bandeja del sistema (abrir, nuevo mensaje, salir; no leídos).
    #[serde(default = "yes")]
    pub tray_icon: bool,
    /// R1.2: al cerrar la ventana, IureDesk sigue en la bandeja (y avisando); «Salir» en el menú
    /// del icono lo cierra.
    #[serde(default)]
    pub close_to_tray: bool,
    /// Cada cuántos segundos se consultan los avisos y menciones de Iurefficient (60–3600).
    #[serde(default = "default_iure_poll")]
    pub iure_poll_secs: u32,
    /// F9.6: instancia de Iurefficient elegida para el panel por cuenta de correo (correo en
    /// minúsculas → `host`); sin entrada, la principal.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub iure_instance_by_account: std::collections::BTreeMap<String, String>,
    /// F9.7: instancia de Iurefficient del proveedor del asistente (`None` = la principal).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_iure_instance: Option<String>,
    /// Vista del calendario.
    #[serde(default)]
    pub cal_view: crate::calendar::nav::CalView,
    /// S1.34: vista de las tareas (lista, tablero o por caso).
    #[serde(default)]
    pub task_view: crate::tasks_view::TaskView,
    /// Calendarios ocultos (ids locales).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_calendars: Vec<u64>,
    /// Calendarios duplicados (misma colección que otra cuenta) que el usuario quiere ver; los
    /// demás duplicados se ocultan solos (BUG-DUP).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shown_duplicate_calendars: Vec<u64>,
    /// P.10: calendarios lado a lado (una franja por calendario visible en día y semanas).
    #[serde(default)]
    pub cal_side_by_side: bool,
    /// Segunda zona horaria en la rejilla del calendario (IANA).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secondary_tz: Option<String>,
    /// Avisar con una notificación del escritorio de los recordatorios.
    #[serde(default = "yes")]
    pub notify_reminders: bool,
    /// Usar la barra de título del sistema en vez de la integrada (se aplica al reiniciar).
    #[serde(default)]
    pub native_decorations: bool,
    /// Qué se ve al abrir.
    #[serde(default)]
    pub start: StartPref,
    /// Último módulo visto (`mail`, `calendar`…), para «Donde lo dejé».
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_module: Option<String>,
    /// Última carpeta del correo (`unified:inbox`, `folder:12`…).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_folder: Option<String>,
    /// Tipografía de la interfaz: `inter` (incluida), `system` (la del escritorio) o
    /// `family:<nombre>` (una familia instalada). La interpreta `iurefficient_ui::fonts::FontChoice`.
    #[serde(default = "default_font")]
    pub font: String,
    /// Tamaño del texto en % (90–130).
    #[serde(default = "default_text_scale")]
    pub text_scale_pct: u32,
    /// Texto nítido: letras alineadas a píxeles enteros (más nítido con escalado fraccionario).
    #[serde(default)]
    pub crisp_text: bool,
    /// Mostrar en Contactos los contactos sin ningún dato.
    #[serde(default)]
    pub show_empty_contacts: bool,
    /// P.11: grupos marcados «no son duplicados» (los UID de cada grupo, ordenados).
    #[serde(default)]
    pub ignored_duplicates: Vec<Vec<String>>,
    /// S1.12: revisar la ortografía al escribir (redactor, notas, eventos).
    #[serde(default = "yes")]
    pub spell_check: bool,
    /// S1.12: idiomas del corrector (`es`, `en`, `fr`… o una variante, `es_MX`), en orden.
    #[serde(default = "default_spell_languages")]
    pub spell_languages: Vec<String>,
    /// UX-6: carpeta de las notas en Markdown (`None` = `Documentos/IureDesk/Notas`). Puede ser
    /// una unidad de IureDav para que las notas lleguen a Iurefficient.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes_dir: Option<String>,
    /// UX-3: ancho del panel de lectura (puntos) que dejó el usuario; `None` = automático.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading_width: Option<u32>,
    /// UX-3: zoom del cuerpo del mensaje en % ([`READING_ZOOM_RANGE`]).
    #[serde(default = "default_reading_zoom")]
    pub reading_zoom_pct: u32,
    /// UX-3: panel contextual (Iurefficient, contacto) plegado a un riel delgado.
    #[serde(default)]
    pub context_collapsed: bool,
    /// UX-17: cuentas ocultas con el ojo del panel de carpetas (ids): sus carpetas no se despliegan
    /// y sus correos no salen en las vistas de todas las cuentas ni en las búsquedas.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_accounts: Vec<u64>,
    /// P.7: carpetas inteligentes (búsquedas guardadas), en su orden.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub smart_folders: Vec<crate::session::SmartFolder>,
    /// P.9: cifrar los datos de este equipo (se aplica al abrir IureDesk; ver `store_open`).
    #[serde(default)]
    pub encrypt_store: bool,
    /// UX-28: color elegido por cuenta (`0xRRGGBB`); las demás toman el de la paleta según su orden.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub account_colors: std::collections::BTreeMap<u64, u32>,
    /// UX-28: pasos rápidos (varias acciones en un clic).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quick_steps: Vec<crate::quick_steps::QuickStep>,
    /// UX-18: columnas del correo plegadas a un riel (cuentas y carpetas, lista, lectura).
    #[serde(default)]
    pub folders_collapsed: bool,
    #[serde(default)]
    pub list_collapsed: bool,
    #[serde(default)]
    pub reading_collapsed: bool,
    /// UX-3: dónde va el panel contextual.
    #[serde(default)]
    pub context_layout: ContextLayout,
    /// UX-3: tamaño de la ventana de lectura propia (puntos), recordado al cerrarla.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reader_size: Option<[u32; 2]>,
    /// UX-5: cuándo se cargan solas las imágenes remotas.
    #[serde(default)]
    pub remote_images: crate::remote_images::RemoteImages,
    /// UX-5: remitentes cuyas imágenes se muestran siempre (minúsculas).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_senders: Vec<String>,
    /// UX-5: dominios cuyas imágenes se muestran siempre (minúsculas; incluye subdominios).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub image_domains: Vec<String>,
    /// UX-13: fondo de «Mi día».
    #[serde(default)]
    pub today_background: crate::today_bg::TodayBackground,
    /// UX-27: color de la barra lateral (riel de módulos y paneles de la izquierda); `None` = del
    /// tema. El texto de encima pasa a la paleta clara u oscura según lo oscuro del color.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sidebar_color: Option<[u8; 3]>,
    /// UX-27: color de la barra de título integrada (la de la búsqueda); `None` = del tema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub titlebar_color: Option<[u8; 3]>,
    /// UX-28: color de acento (botones principales, selección, enlaces); `None` = el de la marca.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<[u8; 3]>,
    /// UX-28: fondo de la lista de correos; `None` = del tema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_color: Option<[u8; 3]>,
    /// UX-28: fondo del panel de lectura (alrededor del mensaje); `None` = del tema.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading_color: Option<[u8; 3]>,
    /// Inicio de sesión con Microsoft de la propia organización (F8.1).
    #[serde(default, skip_serializing_if = "MicrosoftOrg::is_empty")]
    pub microsoft_org: MicrosoftOrg,
    /// UX-15: orden, columna y tarjetas quitadas de «Mi día».
    #[serde(default)]
    pub today_layout: crate::today_layout::TodayLayout,
    /// UX-15: el clima de hoy en la cabecera de «Mi día».
    #[serde(default)]
    pub weather: crate::weather::WeatherPref,
    /// S1.36: noticias habladas en la cabecera de «Mi día».
    #[serde(default)]
    pub news: crate::news::NewsPref,
    /// R3.2: buscar versiones nuevas de IureDesk al arrancar y cada día.
    #[serde(default = "yes")]
    pub update_check: bool,
    /// S1.19: distribución de los mapas mentales que no piden una en su metadato.
    #[serde(default)]
    pub mindmap_layout: MindmapLayout,
    /// S1.6: planes de IureProject que se siguen en «Hoy» (rutas absolutas).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projects: Vec<String>,
    /// S1.39: junto a un correo, los archivos ligados en IureFiles a esa persona.
    #[serde(default = "yes")]
    pub local_files: bool,
}

/// S1.19: cómo se dibujan los mapas mentales de las notas (la UI lo traduce a
/// `iuredesk_html_view::mindmap::Layout`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MindmapLayout {
    /// Centro a la izquierda, ramas a la derecha.
    Right,
    /// En abanico alrededor del centro (como IureEditor).
    Radial,
    /// Ramas a ambos lados del centro (por omisión, decisión del dueño 2026-11-20).
    #[default]
    Balanced,
    /// De arriba abajo (organigrama).
    Down,
}

impl MindmapLayout {
    pub const ALL: [MindmapLayout; 4] =
        [MindmapLayout::Right, MindmapLayout::Radial, MindmapLayout::Balanced, MindmapLayout::Down];

    pub fn label(self) -> &'static str {
        match self {
            MindmapLayout::Right => crate::lang::pick("To the right", "Hacia la derecha"),
            MindmapLayout::Radial => crate::lang::pick("Radial (as in IureEditor)", "Radial (como IureEditor)"),
            MindmapLayout::Balanced => crate::lang::pick("Both sides", "A ambos lados"),
            MindmapLayout::Down => crate::lang::pick("Top to bottom", "De arriba abajo"),
        }
    }
}

/// UX-3: dónde se muestra el panel contextual.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextLayout {
    /// Columna a la derecha si la ventana mide al menos [`CONTEXT_STRIP_BELOW`] puntos; si no,
    /// franja bajo la cabecera del mensaje.
    #[default]
    Auto,
    /// Siempre columna a la derecha (si cabe).
    Side,
    /// Siempre franja compacta bajo la cabecera del mensaje.
    Strip,
}

impl ContextLayout {
    pub const ALL: [ContextLayout; 3] = [ContextLayout::Auto, ContextLayout::Side, ContextLayout::Strip];

    pub fn label(self) -> &'static str {
        match self {
            ContextLayout::Auto => crate::lang::pick("Automatic", "Automático"),
            ContextLayout::Side => crate::lang::pick("Column on the right", "Columna a la derecha"),
            ContextLayout::Strip => crate::lang::pick("Strip under the header", "Franja bajo la cabecera"),
        }
    }

    /// ¿Franja (y no columna) con una ventana de este ancho?
    pub fn strip_at(self, window_width: f32) -> bool {
        match self {
            ContextLayout::Auto => window_width < CONTEXT_STRIP_BELOW,
            ContextLayout::Side => false,
            ContextLayout::Strip => true,
        }
    }
}

/// Por debajo de este ancho de ventana (puntos), el panel contextual automático va en franja.
pub const CONTEXT_STRIP_BELOW: f32 = 1300.0;

/// Zoom aceptado del cuerpo del mensaje (%).
pub const READING_ZOOM_RANGE: std::ops::RangeInclusive<u32> = 50..=300;
/// Paso del zoom (%).
pub const READING_ZOOM_STEP: u32 = 10;

fn default_reading_zoom() -> u32 {
    100
}

fn default_font() -> String {
    "inter".into()
}

fn default_text_scale() -> u32 {
    100
}

/// Tamaños de texto aceptados (%).
pub const TEXT_SCALE_RANGE: std::ops::RangeInclusive<u32> = 90..=130;
/// Paso del tamaño del texto (el del deslizador de Ajustes).
pub const TEXT_SCALE_STEP: u32 = 5;

impl Prefs {
    /// Tamaño del texto acotado a [`TEXT_SCALE_RANGE`], como factor (1.0 = 100 %).
    pub fn text_scale(&self) -> f32 {
        let pct = self.text_scale_pct.clamp(*TEXT_SCALE_RANGE.start(), *TEXT_SCALE_RANGE.end());
        pct as f32 / 100.0
    }

    /// Zoom del cuerpo acotado, como factor (1.0 = 100 %).
    pub fn reading_zoom(&self) -> f32 {
        self.reading_zoom_pct.clamp(*READING_ZOOM_RANGE.start(), *READING_ZOOM_RANGE.end()) as f32 / 100.0
    }

    /// R4.1: sube (`+1`), baja (`-1`) o restablece (`0`) el tamaño del texto de toda la app en
    /// pasos de [`TEXT_SCALE_STEP`]; devuelve el nuevo %.
    pub fn step_text_scale(&mut self, dir: i32) -> u32 {
        let cur = self.text_scale_pct.clamp(*TEXT_SCALE_RANGE.start(), *TEXT_SCALE_RANGE.end());
        let next = match dir.signum() {
            0 => default_text_scale(),
            1 => cur.saturating_add(TEXT_SCALE_STEP),
            _ => cur.saturating_sub(TEXT_SCALE_STEP),
        };
        self.text_scale_pct = next.clamp(*TEXT_SCALE_RANGE.start(), *TEXT_SCALE_RANGE.end());
        self.text_scale_pct
    }

    /// Sube (`+1`), baja (`-1`) o restablece (`0`) el zoom del cuerpo; devuelve el nuevo %.
    pub fn step_reading_zoom(&mut self, dir: i32) -> u32 {
        let cur = self.reading_zoom_pct.clamp(*READING_ZOOM_RANGE.start(), *READING_ZOOM_RANGE.end());
        let next = match dir.signum() {
            0 => 100,
            1 => cur.saturating_add(READING_ZOOM_STEP),
            _ => cur.saturating_sub(READING_ZOOM_STEP),
        };
        self.reading_zoom_pct = next.clamp(*READING_ZOOM_RANGE.start(), *READING_ZOOM_RANGE.end());
        self.reading_zoom_pct
    }
}

fn default_iure_poll() -> u32 {
    120
}

fn default_read_delay() -> u32 {
    1_000
}

fn default_undo_send() -> u32 {
    10
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            theme: ThemePref::default(),
            density: DensityPref::default(),
            scheme: ShortcutScheme::default(),
            conversations: true,
            lang: None,
            show_today: true,
            mark_read_on_open: true,
            mark_read_delay_ms: default_read_delay(),
            send_undo_secs: default_undo_send(),
            notify_new_mail: true,
            tray_icon: true,
            close_to_tray: false,
            iure_poll_secs: default_iure_poll(),
            iure_instance_by_account: Default::default(),
            ai_iure_instance: None,
            cal_view: crate::calendar::nav::CalView::default(),
            task_view: crate::tasks_view::TaskView::default(),
            hidden_calendars: Vec::new(),
            shown_duplicate_calendars: Vec::new(),
            cal_side_by_side: false,
            secondary_tz: None,
            notify_reminders: true,
            native_decorations: false,
            start: StartPref::Today,
            last_module: None,
            last_folder: None,
            font: default_font(),
            text_scale_pct: default_text_scale(),
            crisp_text: false,
            show_empty_contacts: false,
            ignored_duplicates: Vec::new(),
            spell_check: true,
            spell_languages: default_spell_languages(),
            today_background: Default::default(),
            sidebar_color: None,
            titlebar_color: None,
            accent_color: None,
            list_color: None,
            reading_color: None,
            microsoft_org: MicrosoftOrg::default(),
            today_layout: Default::default(),
            weather: Default::default(),
            news: Default::default(),
            update_check: true,
            mindmap_layout: MindmapLayout::Balanced,
            projects: Vec::new(),
            local_files: true,
            notes_dir: None,
            reading_width: None,
            reading_zoom_pct: default_reading_zoom(),
            context_collapsed: false,
            hidden_accounts: Vec::new(),
            smart_folders: Vec::new(),
            encrypt_store: false,
            account_colors: std::collections::BTreeMap::new(),
            quick_steps: Vec::new(),
            folders_collapsed: false,
            list_collapsed: false,
            reading_collapsed: false,
            context_layout: ContextLayout::Auto,
            reader_size: None,
            remote_images: crate::remote_images::RemoteImages::Ask,
            image_senders: Vec::new(),
            image_domains: Vec::new(),
        }
    }
}

impl Prefs {
    /// Ruta por omisión (`<config>/iuredesk/prefs.json`).
    pub fn default_path() -> Option<PathBuf> {
        iuredesk_accounts::store::config_dir().map(|d| d.join("prefs.json"))
    }

    /// Lee las preferencias; ante cualquier problema devuelve las de omisión.
    pub fn load(path: &Path) -> Prefs {
        let too_big = std::fs::metadata(path).map(|m| m.len() > MAX_PREFS_BYTES).unwrap_or(true);
        if too_big {
            return Prefs::default();
        }
        std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    /// Guarda las preferencias de forma atómica.
    pub fn save(&self, path: &Path) -> Result<(), crate::EngineError> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| crate::EngineError::Io(e.to_string()))?;
        iuredesk_accounts::store::write_atomic(path, &json).map_err(|e| crate::EngineError::Io(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_garbage() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("prefs.json");
        assert_eq!(Prefs::load(&p), Prefs::default(), "sin archivo: omisión");
        let prefs = Prefs { density: DensityPref::Dense, scheme: ShortcutScheme::Gmail, ..Default::default() };
        prefs.save(&p).unwrap();
        assert_eq!(Prefs::load(&p), prefs);
        std::fs::write(&p, b"{no es json").unwrap();
        assert_eq!(Prefs::load(&p), Prefs::default());
        // Campos que faltan toman su valor por omisión.
        std::fs::write(&p, br#"{"theme":"dark"}"#).unwrap();
        let p2 = Prefs::load(&p);
        assert_eq!(p2.theme, ThemePref::Dark);
        assert!(p2.conversations);
        // Sin la clave, mapas a ambos lados (por omisión desde 2026-11-20); con ella, la elegida.
        assert_eq!(p2.mindmap_layout, MindmapLayout::Balanced);
        std::fs::write(&p, br#"{"mindmap_layout":"radial"}"#).unwrap();
        assert_eq!(Prefs::load(&p).mindmap_layout, MindmapLayout::Radial);
        let prefs = Prefs { mindmap_layout: MindmapLayout::Down, ..Default::default() };
        prefs.save(&p).unwrap();
        assert_eq!(Prefs::load(&p), prefs);
    }

    #[test]
    fn microsoft_org_validates_and_round_trips() {
        assert!(MicrosoftOrg::validated("no es un id", "").is_err());
        assert!(MicrosoftOrg::validated("", "contoso.com/../x").is_err());
        let org = MicrosoftOrg::validated(" 0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0 ", " Contoso.COM ").unwrap();
        assert_eq!(org.tenant, "contoso.com");
        let s = org.oauth_settings();
        assert_eq!(s.microsoft_credentials().unwrap().client_id, "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0");
        assert!(s.microsoft().unwrap().authorize_url.contains("/contoso.com/oauth2/"));
        // Vacío: nada en `prefs.json` y los valores de la compilación.
        let empty = MicrosoftOrg::validated(" ", "").unwrap();
        assert!(empty.is_empty());
        assert_eq!(empty.oauth_settings(), iuredesk_oauth::OAuthSettings::default());
        assert!(!serde_json::to_string(&Prefs::default()).unwrap().contains("microsoft_org"));
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("prefs.json");
        let prefs = Prefs { microsoft_org: org, ..Default::default() };
        prefs.save(&p).unwrap();
        assert_eq!(Prefs::load(&p), prefs);
    }

    #[test]
    fn typography_round_trip_and_clamp() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("prefs.json");
        let prefs = Prefs {
            font: "family:IBM Plex Sans".into(),
            text_scale_pct: 115,
            crisp_text: true,
            show_empty_contacts: true,
            spell_check: false,
            spell_languages: vec!["fr".into()],
            today_background: Default::default(),
            // UX-27.
            sidebar_color: Some([0x1f, 0x29, 0x37]),
            titlebar_color: Some([0x1e, 0x3a, 0x8a]),
            // UX-28.
            list_color: Some([0xf5, 0xf0, 0xe6]),
            accent_color: Some([0x10, 0xb9, 0x81]),
            reading_color: Some([0x0f, 0x76, 0x6e]),
            ..Default::default()
        };
        prefs.save(&p).unwrap();
        let back = Prefs::load(&p);
        assert_eq!(back, prefs);
        assert!((back.text_scale() - 1.15).abs() < 1e-6);
        // Lo viejo (sin estos campos) toma Inter al 100 %.
        std::fs::write(&p, br#"{"theme":"dark"}"#).unwrap();
        let old = Prefs::load(&p);
        assert_eq!((old.font.as_str(), old.text_scale_pct, old.crisp_text), ("inter", 100, false));
        assert_eq!(Prefs { text_scale_pct: 500, ..Default::default() }.text_scale(), 1.3);
        assert_eq!(Prefs { text_scale_pct: 0, ..Default::default() }.text_scale(), 0.9);
    }

    #[test]
    fn reading_layout_round_trip_and_zoom_steps() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("prefs.json");
        let prefs = Prefs {
            reading_width: Some(720),
            reading_zoom_pct: 130,
            context_collapsed: true,
            context_layout: ContextLayout::Strip,
            reader_size: Some([900, 700]),
            ..Default::default()
        };
        prefs.save(&p).unwrap();
        assert_eq!(Prefs::load(&p), prefs);
        std::fs::write(&p, br#"{"theme":"dark"}"#).unwrap();
        let old = Prefs::load(&p);
        assert_eq!(
            (old.reading_zoom_pct, old.context_collapsed, old.context_layout),
            (100, false, ContextLayout::Auto)
        );
        let mut z = Prefs { reading_zoom_pct: 290, ..Default::default() };
        let mut t = Prefs::default();
        assert_eq!(t.step_text_scale(1), 105);
        for _ in 0..20 {
            t.step_text_scale(1);
        }
        assert_eq!(t.text_scale_pct, 130, "tope");
        assert_eq!(t.step_text_scale(-1), 125);
        assert_eq!(t.step_text_scale(0), 100);
        assert_eq!(z.step_reading_zoom(1), 300);
        assert_eq!(z.step_reading_zoom(1), 300, "tope");
        assert_eq!(z.step_reading_zoom(0), 100);
        z.reading_zoom_pct = 0;
        assert_eq!(z.step_reading_zoom(-1), 50, "basura acotada");
        assert!(ContextLayout::Auto.strip_at(1280.0) && !ContextLayout::Auto.strip_at(1440.0));
        assert!(!ContextLayout::Side.strip_at(800.0) && ContextLayout::Strip.strip_at(2000.0));
    }

    #[test]
    fn keys() {
        for d in DensityPref::ALL {
            assert_eq!(DensityPref::from_key(d.key()), Some(d));
        }
        for t in ThemePref::ALL {
            assert_eq!(ThemePref::from_key(t.key()), Some(t));
        }
        for s in ShortcutScheme::ALL {
            assert_eq!(ShortcutScheme::from_key(s.key()), Some(s));
        }
    }
}
