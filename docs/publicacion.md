# Publicación e instaladores

Código abierto (Apache-2.0) y público desde 2026-10-28. La CI y los releases viven en el mismo
repositorio `ellaguno/iuredesk`; no hay repositorio aparte de descargas. Cada etiqueta publica un
Release normal (el «último»), que es lo que instala y actualiza
[iureapps](https://github.com/ellaguno/iureapps), el lanzador de la suite.

## Paquetes

| Orden | Resultado en `dist/` |
|---|---|
| `cargo xtask dist [--tag vX.Y.Z]` | `iuredesk-<versión>-x86_64-linux.tar.gz` (binario, `LICENSE.md`, `NOTICE`, `README.txt`, `THIRD-PARTY-NOTICES.txt`) + `SHA256SUMS` |
| `cargo xtask package linux` | lo anterior + `IureDesk_<versión>-linux-x64.deb` + `IureDesk_<versión>-linux-x64.AppImage` |
| `cargo xtask package windows` | `IureDesk_<versión>-windows-x64.exe` (NSIS, por usuario, sin UAC, silencioso con `/S`) |
| | `IureDesk_<versión>-windows-x64.msi` (Windows Installer por máquina en `Archivos de programa`, pide elevación; silencioso con `msiexec /i … /qn`, `DESKTOPSHORTCUT=0` omite el acceso del escritorio). Armado en Rust puro (`xtask/src/msi.rs`, crates `msi` + `cab`, sin WiX) con la misma integración que el `.exe`, en HKLM, y la clave `HKLM\Software\Iurefficient\IureDesk` (versión, carpeta, `ProductCode`) que lee iureapps. `release.yml` lo instala y desinstala en la máquina de Windows |
| `cargo xtask package macos [--target x86_64-apple-darwin]` | `IureDesk.app` + `IureDesk_<versión>-macos-<arm64\|x64>.app.tar.gz` + `IureDesk_<versión>-macos-<arm64\|x64>.dmg` |
| `cargo xtask sign <archivos…>` | `<archivo>.sig` (minisign; ver «Firmas para iureapps») |

Los nombres siguen el esquema de iureapps (`catalog.rs`, `select_asset`): el instalador se reconoce
por el final `-<plataforma><ext>` con plataforma `linux-x64`, `windows-x64`, `macos-arm64` o
`macos-x64`, y su firma es el mismo nombre más `.sig`. No hay `.rpm`: cargo-packager 0.11.8 no lo
genera (en Fedora/openSUSE iureapps usa el AppImage). iureapps instala el AppImage en
`~/.local/share/iureapps/apps/IureDesk.AppImage` con su propia entrada de menú, el `.deb` (que deja
`/usr/bin/iuredesk`, el `linux_bins` del catálogo), el `.exe` con `/S` (clave `Uninstall\IureDesk`
de HKCU) y el `.app.tar.gz` en `/Applications/IureDesk.app`.

Tamaños de referencia (0.1.0-alpha.3, Linux x86_64, 2026-10-29): `.tar.gz` 29,7 MB, `.deb` 29,9 MB,
AppImage 28,0 MB (0.1.0-alpha.0: 20,3 / 20,5 / 19,5 MB). Revisados por dentro: `.desktop` válido
(`desktop-file-validate`), metainfo válido (`appstreamcli validate`), iconos hicolor 16–512 + SVG.

Opciones comunes: `--tag vX.Y.Z` (falla si no coincide con la versión del workspace) y
`--target <triple>`. Cada orden compila con el perfil `dist` (release sin símbolos), genera los
avisos de terceros para ese destino y deja `SHA256SUMS` con todos los paquetes.

`package` usa **cargo-packager 0.11.8** por su CLI (herramienta de compilación, aceptada por el
criterio del dueño; nada de ella entra en el binario): `cargo install cargo-packager --version
0.11.8 --locked` (o `CARGO_PACKAGER=/ruta/al/binario`). La configuración la arma `xtask`
(`xtask/src/package.rs`) y queda en `target/packager/<triple>/packager.json`. cargo-packager descarga
en la primera ejecución sus propias herramientas (linuxdeploy/AppRun en Linux, NSIS en Windows).

### Integración con el escritorio
El identificador es el mismo en todo: `com.iurefficient.IureDesk` (id de AppStream,
`CFBundleIdentifier`, AUMID de Windows y `APP_ID` de `iuredesk-desktop`; lo comprueba
`xtask package::tests::identifier_matches_app`). La app recibe por argumento rutas, `file://`,
`mailto:` e `iuredesk://…` (una segunda instancia se los pasa a la ventana abierta, R1.2).

- **Linux**: `packaging/linux/iuredesk.desktop` (`Exec=iuredesk %U`,
  `MimeType=x-scheme-handler/mailto;text/calendar;text/vcard;text/x-vcard;message/rfc822;x-scheme-handler/iuredesk;`,
  `Categories=Office;Email;Calendar;ContactManagement;`, acción «Mensaje nuevo»), metainfo AppStream
  `com.iurefficient.IureDesk.metainfo.xml` en `/usr/share/metainfo/`, iconos hicolor 16–512 + SVG
  escalable, documentos en `/usr/share/doc/iuredesk/`. El `.deb` y el AppImage llevan lo mismo
  (el AppImage trae el `.desktop` en su raíz para la integración de AppImageLauncher/iureapps).
- **Windows** (`packaging/windows/default-apps.nsh`, que xtask pasa como `preinstallSection` de la
  plantilla NSIS de cargo-packager; todo en HKCU, sin diálogos, así que `/S` sigue valiendo):
  - protocolo `iuredesk` (`HKCU\Software\Classes\iuredesk`, `URL Protocol`,
    `shell\open\command` = `"…\iuredesk.exe" "%1"`): el clic en un aviso lo usa;
  - AUMID `HKCU\Software\Classes\AppUserModelId\com.iurefficient.IureDesk` con `DisplayName` e
    `IconUri` (`iuredesk.ico` junto al `.exe`): los avisos salen aunque falte el acceso directo
    (la app también lo registra al arrancar). Los accesos directos del menú Inicio y del escritorio
    llevan el mismo AUMID por la plantilla de cargo-packager (`ApplicationID::Set`; el complemento
    lo descarga cargo-packager al compilar, como el propio NSIS);
  - ProgID `IureDesk.mailto` y `IureDesk.eml/.ics/.vcf` (orden con comillas), `OpenWithProgids`
    de cada extensión («Abrir con»), `Applications\iuredesk.exe` y las capacidades en
    `RegisteredApplications`: IureDesk aparece en *Configuración → Aplicaciones → Aplicaciones
    predeterminadas*. Windows no permite que un instalador se imponga como predeterminado; lo elige
    el usuario.
  - El desinstalador lo borra todo (el protocolo solo si apunta a esta instalación; las claves
    `.eml`/`.ics`/`.vcf` solo si quedan vacías).
  - No se usan `fileAssociations` ni `deepLinkProtocols` de cargo-packager 0.11.8 en Windows: su
    macro escribe la orden sin comillas en la ruta del `.exe`, se apropia del valor por omisión de
    `.eml` y su desinstalador no borra ni asociaciones ni protocolos.
- **macOS**: `packaging/macos/Info.plist` (va en `macos.infoPlistPath` y cargo-packager lo mezcla
  sobre el que genera, que pone nombre, ejecutable, versión, icono `.icns` y macOS 11 como mínimo):
  `CFBundleIdentifier`, `CFBundleURLTypes` (`iuredesk` y `mailto`), `CFBundleDocumentTypes`
  (`.eml` `com.apple.mail.email`, `.ics` `com.apple.ical.ics`, `.vcf` `public.vcard`; rol
  *Viewer*, rango *Alternate*) y `LSApplicationCategoryType` productividad. No hace falta
  `NSUserNotificationAlertStyle` (los avisos usan `UNUserNotificationCenter`).
  macOS entrega los enlaces y archivos como Apple Events, no por argumento, y winit 0.30 no los
  expone: los recoge `iuredesk-macos-events` (R1.4, único `unsafe` del workspace, ver
  `docs/excepciones.md`), que registra `kAEGetURL` y `kAEOpenDocuments` en `NSAppleEventManager`
  antes del bucle de eventos y los pasa por el mismo camino que los argumentos (también en frío:
  lo que llega antes de la ventana espera en una bandeja). El clic en un aviso del sistema lo
  recibe el delegado de `UNUserNotificationCenter` del mismo crate (R1.5): el aviso lleva su
  destino (`iuredesk://message/<id>` o `iuredesk://event/<uid>`) en el `userInfo` y entra en la
  misma bandeja; con la app al frente los avisos también se muestran. Solo se ha comprobado que compila para
  `aarch64-apple-darwin` y `x86_64-apple-darwin`; falta la prueba manual de abajo.

  **Prueba manual en un Mac (dueño)**, con el `.app` del `.dmg` instalado en `/Applications`:
  1. Con IureDesk **cerrado**, en Terminal: `open "mailto:ana@example.com?subject=Hola"` (o elige
     IureDesk en Mail → Ajustes → General → Lector de correo y haz clic en un `mailto:` de Safari).
     Debe abrir la app con el redactor ya lleno (arranque en frío).
  2. Con IureDesk **abierto**, repite con otra dirección: se abre otro redactor y la ventana pasa
     al frente (sin segunda instancia en el Dock).
  3. En el Finder, clic derecho en un `.eml` → Abrir con → IureDesk: sale la ventana de solo
     lectura del mensaje. Arrastra a la vez un `.ics` y un `.vcf` al icono del Dock: se abren la
     invitación/eventos y los contactos (prueba con la app cerrada y abierta).
  4. `open "iuredesk://compose?to=luis@example.com"` y, con un mensaje sincronizado,
     `open "iuredesk://message/<Message-ID>"`: abren el redactor y el mensaje.
  5. Avisos (permite las notificaciones de IureDesk la primera vez que lo pida, o en Ajustes del
     Sistema → Notificaciones): con una cuenta que reciba correo, mándate un mensaje y espera el
     aviso. Con IureDesk **al frente** el aviso también debe salir. Pon otra app al frente y haz
     clic en el aviso: IureDesk pasa al frente con ese mensaje abierto (su carpeta y pestaña).
     Repite con el recordatorio de un evento (abre el editor del evento) y, con IureDesk
     **cerrado** (Cmd+Q), haz clic en un aviso que siga en el Centro de notificaciones: debe abrir
     la app y el mensaje. Cerrar el aviso con la «x» no abre nada.
  6. Si algo no llega: `log stream --predicate 'process == "iuredesk"'` mientras repites el paso y
     anota qué pasó; no debe haber cierres ni diálogos.

Pruebas (`cargo test -p xtask package`): `windows_registration` expande los `!define` e
`!insertmacro` de `default-apps.nsh` y comprueba cada clave, que las órdenes llevan comillas, que no
toca HKLM/HKCR ni muestra diálogos y que el desinstalador borra cada valor que escribe;
`macos_info_plist` lee el `Info.plist` con el crate `plist` (el mismo que usa cargo-packager);
`desktop_entry` revisa el `.desktop`.

### Icono
`assets/icons/iuredesk.svg` (y `iuredesk-small.svg` para 16–32 px) son originales del proyecto.
`cargo xtask icons` los rasteriza en Rust puro (resvg) a `iuredesk-<n>.png` (16–1024),
`iuredesk.ico` y `iuredesk.icns`; los generados se versionan. Si cambias un SVG, vuelve a correrlo.

## CI (`.github/workflows/ci.yml`)
En cada push a `main` y en cada PR: `cargo xtask ci` en Ubuntu 22.04, y compilación release +
pruebas en `windows-latest` y `macos-latest`.

## Publicación (`.github/workflows/release.yml`)
Al subir una etiqueta `v*`: compila en paralelo Linux x86_64, Windows x86_64, macOS arm64 y macOS
Intel con `cargo xtask package`, firma cada paquete con `cargo xtask sign` (si existe el secreto
`IUREDESK_MINISIGN_KEY`; si no, avisa y sigue sin `.sig`), junta todo, escribe `latest.json` y
`SHA256SUMS` y **publica** el Release en este mismo repositorio (con `GITHUB_TOKEN`; notas de
`docs/notas/<etiqueta>.md` si existe). Sin etiqueta (*Run workflow*) solo deja los paquetes como
artefactos de la ejecución.

**Por qué no es borrador ni preliminar**: iureapps busca la versión con
`GET /repos/ellaguno/iuredesk/releases/latest`, y GitHub excluye de ahí los borradores y los
marcados como *prerelease*; con cualquiera de los dos iureapps diría «sin versiones publicadas». Por
eso el release sale normal y marcado como `--latest`; la fase la dicen la versión
(`0.1.0-alpha.N`, `0.1.0-beta.N`, `-rc.N`), el título que `release.yml` arma con ella («(alfa)»,
«(beta)», «(candidata)») y el catálogo de iureapps (sección y nota de la fase, en su repositorio). `latest.json` (formato del actualizador de Tauri) es la alternativa que usa
iureapps cuando la API limita las consultas anónimas.

1. Subir `version` en `[workspace.package]` de `Cargo.toml` (y la `<release>` del metainfo) y pasar
   `cargo xtask ci`.
2. `git tag vX.Y.Z && git push origin vX.Y.Z`.
3. Revisar el Release y probar la instalación desde iureapps (`iureapps instalar iuredesk`).

### Microsoft Store (MSIX)
El job de Windows deja además los artefactos `msix-store` (el `.msix` sin firmar que se sube a
Partner Center) y `msix-prueba` (firmado con un certificado de prueba, con su `.cer`), después de
instalar la copia de prueba en el runner y probarla. No van al Release. Manifiesto en
`packaging/msix/AppxManifest.xml`, versión con `cargo xtask msix-version`; detalles en la sección
«Microsoft Store (MSIX)» de [`README.es.md`](../README.es.md#microsoft-store-msix) y política de
privacidad en [`PRIVACY.md`](../PRIVACY.md).

## Firmas para iureapps
iureapps verifica cada instalador con la firma minisign `<archivo>.sig` y la clave pública del
catálogo (`pubkey` de su `AppDef`), igual que el actualizador de Tauri: el `.sig` es el texto de la
firma minisign (precalculada, algoritmo `ED`) en base64, y la clave del catálogo es el texto de
`docs/minisign.pub` en base64. `cargo xtask sign` las produce con el crate `minisign` (Rust puro,
solo herramienta); la prueba `sign::tests::signature_verifies_like_iureapps` firma con una clave
nueva y verifica con el mismo algoritmo y crate que iureapps (`minisign-verify` 0.3).

- Clave pública: `docs/minisign.pub` (id `3B1C53D59E129491`), también en el catálogo de iureapps.
- Clave secreta: **solo** en `~/.config/iuredesk/minisign.key` del dueño (permisos 600, sin
  contraseña) y en el secreto de Actions. Nunca en un repositorio.
- Firmar a mano: `IUREDESK_MINISIGN_KEY_FILE=~/.config/iuredesk/minisign.key cargo xtask sign dist/IureDesk_*`
  (en CI la clave llega en `IUREDESK_MINISIGN_KEY`; si tuviera contraseña, en
  `IUREDESK_MINISIGN_PASSWORD`).
- Rotar la clave: `cargo xtask keygen <secreta> <pública>`, reemplazar `docs/minisign.pub`, la
  `pubkey` del catálogo de iureapps y el secreto.

## Lo que tiene que hacer el dueño

### Secreto de firma minisign (para iureapps)
Una vez, desde el equipo donde está la clave:

```sh
gh secret set IUREDESK_MINISIGN_KEY --repo ellaguno/iuredesk < ~/.config/iuredesk/minisign.key
```

La clave no tiene contraseña, así que no hace falta `IUREDESK_MINISIGN_PASSWORD`. Sin el secreto el
release sale sin `.sig` y iureapps instala avisando «se instala sin verificar».

### Opcional: acceso a repos privados de la suite
El workspace depende de `ellaguno/iurefficient-ui` e `ellaguno/iurefficient-connect`, ambos
**públicos**: no hace falta ningún token. Solo si alguno volviera a ser privado, los flujos
reescriben `https://github.com/` con `SUITE_REPOS_TOKEN` (git del sistema,
`CARGO_NET_GIT_FETCH_WITH_CLI=true`):
1. GitHub → *Settings → Developer settings → Fine-grained personal access tokens → Generate new
   token*. Propietario `ellaguno`; *Only select repositories*: `iurefficient-ui` (y
   `iurefficient-connect`, por si deja de ser público); permisos de repositorio: **Contents: Read-only**
   (Metadata: Read-only se agrega solo). Caducidad: la que prefieras (renuévalo antes).
2. En `ellaguno/iuredesk`: *Settings → Secrets and variables → Actions → New repository secret*
   `SUITE_REPOS_TOKEN` con ese token.
3. *Settings → Actions → General*: permitir acciones de GitHub y de terceros verificados (se usan
   `actions/*` y `Swatinem/rust-cache`). El job `release` pide `contents: write` por sí mismo.

### Firma en macOS (Developer ID + notarización)
Configurada desde 2026-11-09 (equipo `PLNS58WDQF`, distribución directa; no hay versión de Mac App
Store). Con cada etiqueta, el job de macOS de `release.yml`:
1. importa el certificado **Developer ID Application** en un keychain temporal
   (`security create-keychain`, contraseña aleatoria del secreto `KEYCHAIN_PASSWORD`) y toma la
   identidad del equipo con `security find-identity` → `APPLE_SIGNING_IDENTITY`;
2. escribe la clave de App Store Connect en un `.p8` temporal → `APPLE_API_KEY`,
   `APPLE_API_ISSUER`, `APPLE_API_KEY_PATH`;
3. `cargo xtask package macos`: cargo-packager firma el `.app` con *hardened runtime*
   (`--options runtime --timestamp`) y firma el `.dmg` (la clave va con nombres `NOTARY_*` para
   que no notarice el `.app` por su cuenta: serían dos esperas en serie);
4. una sola notarización, la del `.dmg` (`notarytool submit --wait`, hasta 150 min: las primeras
   de una cuenta nueva tardaron ~45 min), cuyo ticket cubre también el `.app` de dentro; engrapa
   el `.dmg` y el `.app`, rehace el `.app.tar.gz` con el `.app` engrapado y comprueba
   `codesign --verify --deep --strict`, `stapler validate` y `spctl --assess` de todo;
5. borra el keychain y la clave aunque algo falle.

Secretos: `DEVELOPER_ID_P12_BASE64` (`base64 -w0 devid.p12 | gh secret set …`),
`DEVELOPER_ID_PASSWORD`, `KEYCHAIN_PASSWORD`, `APPLE_TEAM_ID`, `ASC_KEY_ID`, `ASC_ISSUER_ID` y
`ASC_PRIVATE_KEY` (el `.p8` tal cual). No hace falta perfil de aprovisionamiento ni entitlements:
la app no usa capacidades restringidas. Sin el `.p12` el `.app`/`.dmg` sale sin firmar (Gatekeeper
pedirá *clic derecho → Abrir*); sin la clave de App Store Connect se firma pero no se notariza.
El certificado vence el 2027-12-09: renovarlo antes y volver a cargar los dos primeros secretos.

### Opcional: firma en Windows
Una de dos:
- **Azure Trusted Signing** (recomendado; ~10 USD/mes, requiere verificación de identidad): crear la
  cuenta y el perfil de certificado en Azure, una *app registration* con el rol *Trusted Signing
  Certificate Profile Signer*, y en el repo los secretos `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`,
  `AZURE_TENANT_ID` y la **variable** `WINDOWS_SIGN_COMMAND` =
  `trusted-signing-cli -e https://<región>.codesigning.azure.net -a <cuenta> -c <perfil> -d IureDesk %1`
  (el flujo instala `trusted-signing-cli` si la variable empieza así).
- **Certificado de firma de código** (OV/EV de una CA) exportable como `.pfx`: secretos
  `WINDOWS_CERTIFICATE` (`.pfx` en base64), `WINDOWS_CERTIFICATE_PASSWORD` y
  `WINDOWS_CERTIFICATE_THUMBPRINT` (SHA-1 del certificado); variable opcional
  `WINDOWS_TIMESTAMP_URL` (por omisión `http://timestamp.digicert.com`). Los EV en token USB no
  sirven en la CI alojada.
Sin firma, SmartScreen avisará al instalar.

## Flatpak (P.6)
`cargo xtask flatpak [--from <carpeta|.tar.gz>] [--tag vX.Y.Z]` arma
`dist/IureDesk_<versión>-linux-x64.flatpak` con el mismo binario del `.tar.gz` (runtime
`org.freedesktop.Platform//26.08`, que hace también de SDK: no se compila nada adentro). Necesita la
orden `flatpak` y ese runtime instalado. `release.yml` lo arma en el job de Linux, lo instala, le
pregunta la versión dentro del sandbox, lo firma y lo sube. El usuario lo instala con:

```bash
flatpak install --user IureDesk_<versión>-linux-x64.flatpak
```

Permisos y por qué: ver `xtask/src/flatpak.rs`. Dentro del sandbox:
- las apps hermanas se buscan también en el `/usr` del anfitrión (`/run/host/usr`) y en `/opt`, y se
  lanzan en el anfitrión con `flatpak-spawn --host` (incluidos sus servidores MCP);
- el arranque con la sesión escribe `~/.config/autostart` con `flatpak run com.iurefficient.IureDesk`;
- los datos de IureDesk viven en `~/.var/app/com.iurefficient.IureDesk/` (no se comparten con una
  instalación `.deb`/AppImage).

## Página de descargas (R4.3)
`cargo xtask site dist --tag vX.Y.Z` escribe `dist/site/index.html` (o `--out <carpeta>`): una página
estática, sin JavaScript, con el instalador de cada sistema, su SHA-256, su firma minisign, las notas
y la guía. `release.yml` la genera en cada etiqueta. Para publicarla en GitHub Pages: Settings →
Pages → *Source: GitHub Actions* y la variable del repositorio `IUREDESK_PAGES=true` (Settings →
Secrets and variables → Actions → Variables); el job `pages` la despliega después del release. Un
dominio propio se configura en la misma pantalla de Pages.

## Pendiente
- macOS: hacer la prueba manual de los Apple Events (ver «Integración con el escritorio»).
- Probar los instaladores de Windows y macOS en equipos reales (avisos, «Aplicaciones
  predeterminadas», desinstalación).
- Binario universal de macOS.
- Flatpak: que `iurefficient-connect` lea `~/.config` del anfitrión (la cuenta de Iurefficient de la
  suite, las unidades de IureDav); dentro del sandbox `XDG_CONFIG_HOME` es la de la app. Publicarlo
  en Flathub (manifiesto que compile desde el código, con las fuentes de cargo).
- Autoactualización dentro de la app vía el módulo `releases` de connect (hoy la actualiza iureapps).
- `.rpm` (cargo-packager no lo genera; haría falta otra herramienta).
