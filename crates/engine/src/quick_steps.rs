//! UX-28: pasos rápidos (como los de Outlook): varias acciones sobre los correos elegidos en un
//! solo clic, con un solo «Deshacer». Se guardan en las preferencias; aquí están los datos y su
//! limpieza (son datos del usuario, pero el archivo de preferencias puede venir editado a mano).

use serde::{Deserialize, Serialize};

use crate::lang::Text;

/// Pasos rápidos como mucho.
pub const MAX_STEPS: usize = 12;
/// Acciones por paso como mucho.
pub const MAX_ACTIONS: usize = 6;
/// Largo máximo del nombre.
pub const MAX_NAME: usize = 60;

/// Una acción de un paso rápido.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "folder")]
pub enum StepAction {
    MarkRead,
    MarkUnread,
    Flag,
    Unflag,
    Mute,
    Archive,
    Delete,
    /// Mover a una carpeta (su id local).
    Move(u64),
}

impl StepAction {
    /// Las que se pueden elegir (sin `Move`, que lleva carpeta).
    pub const SIMPLE: [StepAction; 7] = [
        StepAction::MarkRead,
        StepAction::MarkUnread,
        StepAction::Flag,
        StepAction::Unflag,
        StepAction::Mute,
        StepAction::Archive,
        StepAction::Delete,
    ];

    /// ¿Saca los correos de la lista? (Solo puede haber una, y va al final.)
    pub fn removes(self) -> bool {
        matches!(self, StepAction::Mute | StepAction::Archive | StepAction::Delete | StepAction::Move(_))
    }

    /// Nombre para cualquier usuario.
    pub fn label(self) -> Text {
        match self {
            StepAction::MarkRead => Text::new("Mark as read", "Marcar como leído"),
            StepAction::MarkUnread => Text::new("Mark as unread", "Marcar como no leído"),
            StepAction::Flag => Text::new("Flag", "Marcar para seguimiento"),
            StepAction::Unflag => Text::new("Clear flag", "Quitar seguimiento"),
            StepAction::Mute => Text::new("Mute conversation", "Silenciar conversación"),
            StepAction::Archive => Text::new("Archive", "Archivar"),
            StepAction::Delete => Text::new("Delete", "Eliminar"),
            StepAction::Move(_) => Text::new("Move to folder", "Mover a carpeta"),
        }
    }
}

/// Un paso rápido.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickStep {
    pub name: String,
    pub actions: Vec<StepAction>,
}

/// Deja los pasos en forma: nombre recortado (sin nombre, «Paso N»), sin acciones repetidas ni
/// contrarias (leído/no leído, marcar/quitar), como mucho una que saque los correos de la lista y
/// al final, y los topes. Los pasos sin acciones se quitan.
pub fn normalize(steps: Vec<QuickStep>) -> Vec<QuickStep> {
    let mut out = Vec::new();
    for s in steps.into_iter().take(MAX_STEPS * 2) {
        let mut keep: Vec<StepAction> = Vec::new();
        let mut removal: Option<StepAction> = None;
        for a in s.actions.into_iter().take(MAX_ACTIONS * 4) {
            if a.removes() {
                removal = Some(a);
                continue;
            }
            let opposite = match a {
                StepAction::MarkRead => Some(StepAction::MarkUnread),
                StepAction::MarkUnread => Some(StepAction::MarkRead),
                StepAction::Flag => Some(StepAction::Unflag),
                StepAction::Unflag => Some(StepAction::Flag),
                _ => None,
            };
            keep.retain(|k| Some(*k) != opposite);
            if !keep.contains(&a) {
                keep.push(a);
            }
        }
        keep.truncate(MAX_ACTIONS.saturating_sub(usize::from(removal.is_some())));
        keep.extend(removal);
        if keep.is_empty() {
            continue;
        }
        let name: String = s.name.trim().chars().filter(|c| !c.is_control()).take(MAX_NAME).collect();
        let name =
            if name.is_empty() { format!("{} {}", crate::lang::pick("Step", "Paso"), out.len() + 1) } else { name };
        out.push(QuickStep { name, actions: keep });
        if out.len() >= MAX_STEPS {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_orders_and_bounds() {
        let s = normalize(vec![
            QuickStep {
                name: "  Hecho\u{7}  ".into(),
                actions: vec![
                    StepAction::Archive,
                    StepAction::MarkUnread,
                    StepAction::MarkRead,
                    StepAction::MarkRead,
                    StepAction::Move(9),
                    StepAction::Flag,
                ],
            },
            QuickStep { name: "Vacío".into(), actions: vec![] },
            QuickStep { name: String::new(), actions: vec![StepAction::Unflag] },
        ]);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0].name, "Hecho");
        // Lo contrario se reemplaza, lo repetido no se duplica y la última que saca va al final.
        assert_eq!(s[0].actions, vec![StepAction::MarkRead, StepAction::Flag, StepAction::Move(9)]);
        assert!(s[1].name.ends_with(" 2"));
        let many: Vec<QuickStep> =
            (0..40).map(|k| QuickStep { name: format!("p{k}"), actions: vec![StepAction::Flag] }).collect();
        assert_eq!(normalize(many).len(), MAX_STEPS);
    }

    #[test]
    fn serde_round_trip() {
        let s = vec![QuickStep { name: "x".into(), actions: vec![StepAction::MarkRead, StepAction::Move(3)] }];
        let j = serde_json::to_string(&s).unwrap();
        assert!(j.contains("\"kind\":\"move\",\"folder\":3"), "{j}");
        let back: Vec<QuickStep> = serde_json::from_str(&j).unwrap();
        assert_eq!(back, s);
    }
}
