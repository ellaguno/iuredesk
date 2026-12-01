//! Abrir enlaces y lanzar programas. Un rasgo para que las pruebas no abran nada de verdad.

use std::path::Path;
use std::process::Command;

/// Quien abre los deep links y lanza las apps.
pub trait Opener: Send + Sync {
    /// Abre un enlace (`iureditor://…`, `https://…`) con el manejador del SO.
    fn open_url(&self, url: &str) -> std::io::Result<()>;
    /// Lanza un programa con argumentos, sin esperar a que termine.
    fn launch(&self, program: &Path, args: &[String]) -> std::io::Result<()>;
}

/// El del sistema: `open` (crate en Rust puro) para enlaces; `Command` para lanzar. Los dos sin el
/// entorno del AppImage de IureDesk (`iuredesk_desktop::launch`): IureEditor lo heredaba y
/// registraba su `iureditor://` apuntando a nuestro AppImage.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemOpener;

impl Opener for SystemOpener {
    fn open_url(&self, url: &str) -> std::io::Result<()> {
        iuredesk_desktop::launch::open_detached(url)
    }

    fn launch(&self, program: &Path, args: &[String]) -> std::io::Result<()> {
        let is_bundle = program.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"));
        if cfg!(target_os = "macos") && is_bundle {
            let mut c = Command::new("open");
            iuredesk_desktop::launch::clean_env(&mut c);
            c.arg("-a").arg(program);
            if !args.is_empty() {
                c.arg("--args").args(args);
            }
            c.spawn().map(drop)
        } else {
            iuredesk_desktop::launch::spawn_program(program, args)
        }
    }
}

/// El de [`crate::Suite::empty`]: no abre ni lanza nada (responde que sí). Una suite fingida en
/// pruebas («IureEditor instalado en /opt/…») no debe abrir la app real del equipo por su
/// `iureditor://`.
#[derive(Debug, Default, Clone, Copy)]
pub struct NullOpener;

impl Opener for NullOpener {
    fn open_url(&self, _url: &str) -> std::io::Result<()> {
        Ok(())
    }

    fn launch(&self, _program: &Path, _args: &[String]) -> std::io::Result<()> {
        Ok(())
    }
}
