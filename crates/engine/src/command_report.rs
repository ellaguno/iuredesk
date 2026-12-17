//! P.12: el resultado de un comando contado en texto, para quien no tiene ventana (la CLI y el
//! puente con la app abierta). Las llamadas programáticas nunca abren diálogos: lo que necesita
//! una ventana lo dice, y lo que pide confirmación dice cómo confirmarlo (`id:yes`).

use crate::lang::Text;
use crate::session::{NoticeKind, Outcome};

/// Cómo terminó.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReportStatus {
    /// Hecho.
    Ok,
    /// Falló (el texto dice por qué).
    Error,
    /// Pide confirmación: repetirlo con el id que trae el texto.
    Confirm,
    /// Solo se usa en la ventana (abre un editor, la paleta, un menú…).
    Window,
}

impl ReportStatus {
    /// Nombre estable (JSON del puente y de `--json`).
    pub fn as_str(self) -> &'static str {
        match self {
            ReportStatus::Ok => "ok",
            ReportStatus::Error => "error",
            ReportStatus::Confirm => "confirm",
            ReportStatus::Window => "window",
        }
    }

    /// Al revés de [`ReportStatus::as_str`] (lo desconocido es error).
    pub fn parse(s: &str) -> Self {
        match s {
            "ok" => ReportStatus::Ok,
            "confirm" => ReportStatus::Confirm,
            "window" => ReportStatus::Window,
            _ => ReportStatus::Error,
        }
    }
}

/// Resultado de un comando en texto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandReport {
    pub status: ReportStatus,
    pub text: Text,
    /// Con `Confirm`: el id que confirma (`contacts.merge_duplicates:yes`).
    pub confirm: Option<String>,
}

impl CommandReport {
    /// Error con su texto.
    pub fn error(text: Text) -> Self {
        Self { status: ReportStatus::Error, text, confirm: None }
    }
}

/// ¿La UI puede aplicar este resultado sin abrir nada? (Con la app abierta el puente lo aplica:
/// un aviso se ve, un cambio de tema se nota.)
pub fn applies_without_window(out: &Outcome) -> bool {
    matches!(out, Outcome::Done | Outcome::Notice(_) | Outcome::Restyle)
}

/// Cuenta el resultado de `Session::run`.
pub fn report(out: &Outcome) -> CommandReport {
    let done = || Text::new("Done.", "Hecho.");
    match out {
        Outcome::Done | Outcome::Restyle | Outcome::FocusSearch => {
            CommandReport { status: ReportStatus::Ok, text: done(), confirm: None }
        }
        Outcome::Notice(n) => CommandReport {
            status: if n.kind == NoticeKind::Error { ReportStatus::Error } else { ReportStatus::Ok },
            text: n.text.clone(),
            confirm: None,
        },
        Outcome::Confirm { text, command, .. } => CommandReport {
            status: ReportStatus::Confirm,
            text: Text::new(
                format!("{} To confirm, run it as «{command}».", text.en),
                format!("{} Para confirmarlo, ejecútalo como «{command}».", text.es),
            ),
            confirm: Some(command.clone()),
        },
        _ => CommandReport {
            status: ReportStatus::Window,
            text: Text::new(
                "This command is used in the IureDesk window.",
                "Este comando se usa en la ventana de IureDesk.",
            ),
            confirm: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Notice;

    #[test]
    fn each_outcome_has_a_status() {
        assert_eq!(report(&Outcome::Done).status, ReportStatus::Ok);
        assert_eq!(report(&Outcome::Notice(Notice::error(Text::new("x", "x")))).status, ReportStatus::Error);
        assert_eq!(report(&Outcome::OpenPalette).status, ReportStatus::Window);
        let c = report(&Outcome::Confirm {
            text: Text::new("Delete 3?", "¿Eliminar 3?"),
            yes: Text::new("Delete", "Eliminar"),
            command: "contacts.delete:yes".into(),
        });
        assert_eq!(c.status, ReportStatus::Confirm);
        assert_eq!(c.confirm.as_deref(), Some("contacts.delete:yes"));
        assert!(c.text.es.contains("contacts.delete:yes"));
        for s in [ReportStatus::Ok, ReportStatus::Error, ReportStatus::Confirm, ReportStatus::Window] {
            assert_eq!(ReportStatus::parse(s.as_str()), s);
        }
    }
}
