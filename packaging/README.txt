IureDesk
========

Correo, calendario, contactos, notas y tareas de escritorio, integrado con Iurefficient.
Desktop mail, calendar, contacts, notes and tasks, integrated with Iurefficient.

Uso / Usage
-----------
  ./iuredesk                    abre la aplicación / opens the application
  ./iuredesk --sample           buzón de ejemplo / sample mailbox
  ./iuredesk mailto:ana@ej.com  redacta un mensaje / composes a message
  ./iuredesk-cli --help         IureDesk desde la terminal / IureDesk from the terminal
  ./iuredesk-cli buscar factura busca en el correo / searches mail (search, read, calendar…)

En Flatpak / In the Flatpak:
  flatpak run --command=iuredesk-cli com.iurefficient.IureDesk --help

Instaladores / Installers: .deb y AppImage (Linux), instalador .exe (Windows), .dmg (macOS).
Registran IureDesk como gestor de enlaces mailto: e iuredesk: y de archivos .eml, .ics y .vcf.
They register IureDesk as a handler for mailto: and iuredesk: links and .eml, .ics and .vcf files.

Requisitos / Requirements: Linux x86_64 con Wayland o X11 y Vulkan (o GL).

Verificar la descarga / Verify the download:
  sha256sum -c SHA256SUMS

Licencia / License
------------------
Apache-2.0 (LICENSE.md): software libre; puedes usarlo, modificarlo y redistribuirlo según
los términos de la licencia. / Free software under the Apache License, Version 2.0.

Componentes de terceros / Third-party components: THIRD-PARTY-NOTICES.txt.

Outlook, Thunderbird y Apple Mail son marcas de sus respectivos dueños; IureDesk no está afiliado
a ellos. Outlook, Thunderbird and Apple Mail are trademarks of their respective owners; IureDesk
is not affiliated with them.
