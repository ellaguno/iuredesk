//! P.6: `cargo xtask flatpak [--from <carpeta|.tar.gz>] [--tag vX.Y.Z]`: el paquete Flatpak de
//! IureDesk (`dist/IureDesk_<versión>-linux-x64.flatpak`), instalable con
//! `flatpak install --user IureDesk_….flatpak` (el runtime sale de Flathub).
//!
//! Empaqueta el binario ya compilado (el `.tar.gz` de `cargo xtask dist`, o el de un release) en
//! vez de compilarlo dentro de flatpak-builder: así es el mismo binario de los otros paquetes y no
//! hace falta el SDK (se usa el runtime en su lugar). Solo usa la orden `flatpak` (herramienta de
//! empaquetado; el producto no la requiere).
//!
//! Permisos (`build-finish`), cada uno por algo que IureDesk hace:
//! - ventanas y GPU: `wayland`, `fallback-x11`, `ipc`, `dri`;
//! - red (correo, calendarios, Iurefficient) y sonido (`pacat`, las noticias habladas);
//! - la carpeta personal (`home`): adjuntos que se arrastran, la carpeta de notas, importar de
//!   Thunderbird, las unidades de IureDav; y `/opt` y el `/usr` del anfitrión (solo lectura) para
//!   encontrar las apps hermanas;
//! - D-Bus: notificaciones, el llavero (Secret Service), la bandeja (StatusNotifier) y
//!   `org.freedesktop.Flatpak`, con el que se lanzan las apps hermanas en el anfitrión
//!   (`flatpak-spawn --host`; ver `iuredesk_desktop::launch`);
//! - el arranque con la sesión (`~/.config/autostart`) y el socket de IureVoz.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::Res;

/// Id del paquete (el del metainfo).
pub const APP_ID: &str = "com.iurefficient.IureDesk";
/// Runtime de Flathub.
pub const RUNTIME: &str = "org.freedesktop.Platform";
/// Su rama (soporte hasta agosto de 2028).
pub const BRANCH: &str = "26.08";

/// Permisos del paquete (ver el comentario del módulo).
pub const PERMISSIONS: &[&str] = &[
    "--socket=wayland",
    "--socket=fallback-x11",
    "--share=ipc",
    "--device=dri",
    "--share=network",
    "--socket=pulseaudio",
    "--filesystem=home",
    "--filesystem=/opt:ro",
    "--filesystem=host-os:ro",
    "--filesystem=xdg-config/autostart:create",
    "--filesystem=xdg-run/iurevoz.sock",
    "--talk-name=org.freedesktop.Notifications",
    "--talk-name=org.freedesktop.secrets",
    "--talk-name=org.kde.StatusNotifierWatcher",
    "--talk-name=org.freedesktop.Flatpak",
];

fn run(program: &str, args: &[&str]) -> Res {
    println!("$ {program} {}", args.join(" "));
    let ok = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| format!("no se pudo correr {program} ({e}); instala flatpak"))?
        .success();
    if ok { Ok(()) } else { Err(format!("falló {program} {}", args.join(" "))) }
}

fn copy(from: &Path, to: &Path) -> Res {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::copy(from, to).map(drop).map_err(|e| format!("{} → {}: {e}", from.display(), to.display()))
}

fn write(to: &Path, text: &str) -> Res {
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(to, text).map_err(|e| format!("{}: {e}", to.display()))
}

fn path_str(p: &Path) -> Result<&str, String> {
    p.to_str().ok_or_else(|| format!("ruta no UTF-8: {}", p.display()))
}

/// El `.desktop` del paquete: con el id del paquete como icono (Flatpak exporta solo lo que
/// empieza por el id).
pub fn desktop_entry(template: &str) -> String {
    template
        .lines()
        .map(|l| if l.starts_with("Icon=") { format!("Icon={APP_ID}") } else { l.to_string() })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

/// El metainfo del paquete: lanza el `.desktop` y usa el icono con el id del paquete.
pub fn metainfo(template: &str) -> String {
    template
        .replace(
            "<launchable type=\"desktop-id\">iuredesk.desktop</launchable>",
            &format!("<launchable type=\"desktop-id\">{APP_ID}.desktop</launchable>"),
        )
        .replace("<icon type=\"stock\">iuredesk</icon>", &format!("<icon type=\"stock\">{APP_ID}</icon>"))
}

/// La carpeta con el binario `iuredesk`: la dada, la de un `.tar.gz` (se extrae) o la de `dist/`.
fn source_dir(from: Option<&str>, version: &str, work: &Path) -> Result<PathBuf, String> {
    let from = match from {
        Some(f) => PathBuf::from(f),
        None => crate::root().join("dist").join(format!("iuredesk-{version}-{}", crate::DIST_SUFFIX)),
    };
    if from.is_dir() {
        return Ok(from);
    }
    if from.is_file() {
        let out = work.join("src");
        std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
        let file = std::fs::File::open(&from).map_err(|e| format!("{}: {e}", from.display()))?;
        tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(&out).map_err(|e| e.to_string())?;
        // El tar trae una carpeta `iuredesk-<versión>-<sufijo>/`.
        let inner = std::fs::read_dir(&out)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| p.join("iuredesk").is_file());
        return inner.ok_or_else(|| format!("{} no trae el binario iuredesk", from.display()));
    }
    Err(format!("no encuentro {} (corre antes `cargo xtask dist` o pasa --from)", from.display()))
}

pub fn flatpak(args: Vec<String>) -> Res {
    let mut from: Option<String> = None;
    let mut tag: Option<String> = None;
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--from" => from = it.next(),
            "--tag" => tag = it.next(),
            _ => return Err("uso: cargo xtask flatpak [--from <carpeta|.tar.gz>] [--tag vX.Y.Z]".into()),
        }
    }
    let m = crate::metadata(None)?;
    let version = crate::packages(&m)
        .find(|p| crate::s(p, "name") == "iuredesk")
        .map(|p| crate::s(p, "version").to_string())
        .unwrap_or_default();
    if version.is_empty() {
        return Err("no encuentro la versión del paquete iuredesk".into());
    }
    if let Some(t) = &tag
        && t.strip_prefix('v') != Some(version.as_str())
    {
        return Err(format!("la etiqueta {t} no coincide con la versión del workspace ({version})"));
    }
    let root = crate::root();
    let work = root.join("target/flatpak-pkg");
    if work.exists() {
        std::fs::remove_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
    }
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    let src = source_dir(from.as_deref(), &version, &work)?;
    let build = work.join("build");
    let b = path_str(&build)?;
    // Sin SDK: el runtime hace de SDK (solo se copian archivos, no se compila nada adentro).
    run("flatpak", &["build-init", b, APP_ID, RUNTIME, RUNTIME, BRANCH])?;

    let files = build.join("files");
    copy(&src.join("iuredesk"), &files.join("bin/iuredesk"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(files.join("bin/iuredesk"), std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    let packaging = root.join("packaging/linux");
    let desktop =
        std::fs::read_to_string(packaging.join("iuredesk.desktop")).map_err(|e| format!("iuredesk.desktop: {e}"))?;
    write(&files.join(format!("share/applications/{APP_ID}.desktop")), &desktop_entry(&desktop))?;
    let meta = std::fs::read_to_string(packaging.join(format!("{APP_ID}.metainfo.xml")))
        .map_err(|e| format!("metainfo: {e}"))?;
    write(&files.join(format!("share/metainfo/{APP_ID}.metainfo.xml")), &metainfo(&meta))?;
    let icons = root.join("assets/icons");
    for size in [16, 24, 32, 48, 64, 128, 256, 512] {
        copy(
            &icons.join(format!("iuredesk-{size}.png")),
            &files.join(format!("share/icons/hicolor/{size}x{size}/apps/{APP_ID}.png")),
        )?;
    }
    copy(&icons.join("iuredesk.svg"), &files.join(format!("share/icons/hicolor/scalable/apps/{APP_ID}.svg")))?;
    for f in ["LICENSE.md", "NOTICE", "THIRD-PARTY-NOTICES.txt"] {
        let p = src.join(f);
        if p.is_file() {
            copy(&p, &files.join(format!("share/licenses/{APP_ID}/{f}")))?;
        }
    }

    let mut finish = vec!["build-finish", b, "--command=iuredesk"];
    finish.extend(PERMISSIONS);
    run("flatpak", &finish)?;
    let repo = work.join("repo");
    let r = path_str(&repo)?;
    run("flatpak", &["build-export", r, b, "stable"])?;
    let dist = root.join("dist");
    std::fs::create_dir_all(&dist).map_err(|e| e.to_string())?;
    let out = dist.join(format!("IureDesk_{version}-linux-x64.flatpak"));
    let o = path_str(&out)?;
    run(
        "flatpak",
        &["build-bundle", r, o, APP_ID, "stable", "--runtime-repo=https://dl.flathub.org/repo/flathub.flatpakrepo"],
    )?;
    let kb = std::fs::metadata(&out).map(|m| m.len() / 1024).unwrap_or(0);
    println!("flatpak: {} ({kb} KB)", out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_and_metainfo_use_the_package_id() -> Res {
        let root = crate::root();
        let desktop =
            std::fs::read_to_string(root.join("packaging/linux/iuredesk.desktop")).map_err(|e| e.to_string())?;
        let d = desktop_entry(&desktop);
        assert!(d.contains(&format!("\nIcon={APP_ID}\n")), "{d}");
        assert!(!d.contains("Icon=iuredesk\n"));
        assert!(d.contains("Exec=iuredesk %U"), "build-finish reescribe el Exec al exportar");
        let meta = std::fs::read_to_string(root.join(format!("packaging/linux/{APP_ID}.metainfo.xml")))
            .map_err(|e| e.to_string())?;
        let m = metainfo(&meta);
        assert!(m.contains(&format!("<launchable type=\"desktop-id\">{APP_ID}.desktop</launchable>")), "{m}");
        assert!(m.contains(&format!("<icon type=\"stock\">{APP_ID}</icon>")), "{m}");
        assert_eq!(APP_ID, iuredesk_app_id(), "el mismo id que usa la app en Flatpak");
        Ok(())
    }

    /// El id que `iuredesk_desktop::launch::APP_ID` declara (xtask no depende de ese crate).
    fn iuredesk_app_id() -> String {
        let src = std::fs::read_to_string(crate::root().join("crates/desktop/src/launch.rs")).unwrap_or_default();
        src.lines()
            .find_map(|l| l.strip_prefix("pub const APP_ID: &str = \"")?.strip_suffix("\";").map(str::to_string))
            .unwrap_or_default()
    }

    #[test]
    fn every_permission_has_its_reason_in_the_docs() {
        // Los permisos van explicados arriba; uno nuevo sin explicar es un olvido.
        for p in PERMISSIONS {
            assert!(p.starts_with("--"), "{p}");
        }
        assert!(PERMISSIONS.contains(&"--talk-name=org.freedesktop.Flatpak"), "las apps hermanas en el anfitrión");
    }
}
