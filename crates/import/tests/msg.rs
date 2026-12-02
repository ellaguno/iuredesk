//! Mensajes sueltos de Outlook (`.msg`) generados al vuelo con el escritor de `cfb`: correo con
//! destinatarios, categorías, adjunto y mensaje incrustado; contacto; archivos dañados.

use std::io::{Cursor, Write};

use iuredesk_import::msg::{self, MsgContent};
use iuredesk_import::{ImportOptions, Importer, SourceKind, detect};
use iuredesk_store::Store;
use mail_parser::MimeHeaders;

/// Constructor mínimo de `.msg` ([MS-OXMSG]).
struct MsgWriter {
    cf: cfb::CompoundFile<Cursor<Vec<u8>>>,
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

impl MsgWriter {
    fn new() -> Self {
        Self { cf: cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap() }
    }
    fn stream(&mut self, path: &str, data: &[u8]) {
        self.cf.create_stream(path).unwrap().write_all(data).unwrap();
    }
    fn storage(&mut self, path: &str) {
        self.cf.create_storage(path).unwrap();
    }
    /// Propiedad de texto (Unicode).
    fn text(&mut self, dir: &str, id: u16, s: &str) {
        self.stream(&format!("{dir}/__substg1.0_{id:04X}001F"), &utf16(s));
    }
    fn bin(&mut self, dir: &str, id: u16, b: &[u8]) {
        self.stream(&format!("{dir}/__substg1.0_{id:04X}0102"), b);
    }
    /// Tabla de propiedades fijas: (id, tipo, valor de 8 bytes).
    fn fixed(&mut self, dir: &str, header: usize, props: &[(u16, u16, u64)]) {
        let mut t = vec![0u8; header];
        for (id, ty, v) in props {
            t.extend(((u32::from(*id) << 16) | u32::from(*ty)).to_le_bytes());
            t.extend(6u32.to_le_bytes());
            t.extend(v.to_le_bytes());
        }
        self.stream(&format!("{dir}/__properties_version1.0"), &t);
    }
    fn finish(self) -> Vec<u8> {
        self.cf.into_inner().into_inner()
    }
}

/// FILETIME de 2025-01-06 10:00 UTC.
const JAN6: u64 = 133_806_048_000_000_000;

fn mail_msg() -> Vec<u8> {
    let mut w = MsgWriter::new();
    w.fixed("", 32, &[(0x0E07, 0x0003, 1), (0x0E06, 0x0040, JAN6), (0x0039, 0x0040, JAN6)]);
    w.text("", 0x001A, "IPM.Note");
    w.text("", 0x0037, "Presupuesto de la obra");
    w.text("", 0x1000, "Estimado señor, adjunto el presupuesto.");
    w.text("", 0x0C1A, "Ana Ejemplo");
    w.text("", 0x5D01, "ana@example.com");
    w.text("", 0x1035, "<msg-1@example.com>");
    // Categorías: propiedad con nombre «Keywords» de PS_PUBLIC_STRINGS (id 0x8000), multivalor.
    w.storage("/__nameid_version1.0");
    w.stream("/__nameid_version1.0/__substg1.0_00020102", &[]);
    let mut entry = 0u32.to_le_bytes().to_vec(); // desplazamiento en el flujo de nombres
    entry.extend(((2u16 << 1) | 1).to_le_bytes()); // PS_PUBLIC_STRINGS, por nombre
    entry.extend(0u16.to_le_bytes()); // índice → 0x8000
    w.stream("/__nameid_version1.0/__substg1.0_00030102", &entry);
    let name = utf16("Keywords");
    let mut strings = (name.len() as u32).to_le_bytes().to_vec();
    strings.extend(name);
    w.stream("/__nameid_version1.0/__substg1.0_00040102", &strings);
    let cat = utf16("Obra");
    w.stream("/__substg1.0_8000101F", &(cat.len() as u32).to_le_bytes());
    w.stream("/__substg1.0_8000101F-00000000", &cat);
    // Destinatarios.
    for (i, (kind, n, e)) in [(1u64, "Luis", "luis@example.org"), (2, "Copia", "cc@example.org")].iter().enumerate() {
        let d = format!("/__recip_version1.0_#{i:08X}");
        w.storage(&d);
        w.fixed(&d, 8, &[(0x0C15, 0x0003, *kind)]);
        w.text(&d, 0x3001, n);
        w.text(&d, 0x39FE, e);
    }
    // Adjunto de datos.
    let a = "/__attach_version1.0_#00000000";
    w.storage(a);
    w.fixed(a, 8, &[(0x3705, 0x0003, 1)]);
    w.text(a, 0x3707, "datos.csv");
    w.text(a, 0x370E, "text/csv");
    w.bin(a, 0x3701, b"concepto,importe\ncemento,100\n");
    // Mensaje incrustado (reenviado como adjunto).
    let b = "/__attach_version1.0_#00000001";
    w.storage(b);
    w.fixed(b, 8, &[(0x3705, 0x0003, 5)]);
    w.text(b, 0x3001, "Pedido anterior");
    let inner = format!("{b}/__substg1.0_3701000D");
    w.storage(&inner);
    w.fixed(&inner, 24, &[(0x0039, 0x0040, JAN6)]);
    w.text(&inner, 0x001A, "IPM.Note");
    w.text(&inner, 0x0037, "Pedido anterior");
    w.text(&inner, 0x1000, "Texto del pedido anterior.");
    w.finish()
}

fn contact_msg() -> Vec<u8> {
    let mut w = MsgWriter::new();
    w.fixed("", 32, &[]);
    w.text("", 0x001A, "IPM.Contact");
    w.text("", 0x3001, "Beatriz Gómez");
    w.text("", 0x3A06, "Beatriz");
    w.text("", 0x3A11, "Gómez");
    w.text("", 0x3A16, "Constructora Sur");
    w.text("", 0x3A1C, "+52 55 1234 5678");
    // Correo 1: PSETID_Address, LID 0x8083 (índice de GUID 3 → primer GUID del flujo).
    w.storage("/__nameid_version1.0");
    let mut g = 0x0006_2004u32.to_le_bytes().to_vec();
    g.extend([0, 0, 0, 0]);
    g.extend([0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
    w.stream("/__nameid_version1.0/__substg1.0_00020102", &g);
    let mut entry = 0x8083u32.to_le_bytes().to_vec();
    entry.extend((3u16 << 1).to_le_bytes());
    entry.extend(5u16.to_le_bytes()); // → 0x8005
    w.stream("/__nameid_version1.0/__substg1.0_00030102", &entry);
    w.stream("/__nameid_version1.0/__substg1.0_00040102", &[]);
    w.text("", 0x8005, "beatriz@sur.example");
    w.finish()
}

/// *One-off entry ID* Unicode: (nombre, tipo, dirección).
fn one_off(name: &str, kind: &str, addr: &str) -> Vec<u8> {
    let mut b = vec![0u8; 4];
    b.extend([0x81, 0x2B, 0x1F, 0xA4, 0xBE, 0xA3, 0x10, 0x19, 0x9D, 0x6E, 0x00, 0xDD, 0x01, 0x0F, 0x54, 0x02]);
    b.extend(0u16.to_le_bytes());
    b.extend(0x8000u16.to_le_bytes());
    for f in [name, kind, addr] {
        b.extend(utf16(f));
        b.extend([0, 0]);
    }
    b
}

/// Lista de distribución: `PidLidDistributionListOneOffMembers` (PSETID_Address, LID 0x8054).
fn dist_list_msg() -> Vec<u8> {
    let mut w = MsgWriter::new();
    w.fixed("", 32, &[]);
    w.text("", 0x001A, "IPM.DistList");
    w.text("", 0x3001, "Equipo del caso 241");
    w.storage("/__nameid_version1.0");
    let mut g = 0x0006_2004u32.to_le_bytes().to_vec();
    g.extend([0, 0, 0, 0]);
    g.extend([0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
    w.stream("/__nameid_version1.0/__substg1.0_00020102", &g);
    let mut entry = 0x8054u32.to_le_bytes().to_vec();
    entry.extend((3u16 << 1).to_le_bytes());
    entry.extend(2u16.to_le_bytes()); // → 0x8002
    w.stream("/__nameid_version1.0/__substg1.0_00030102", &entry);
    w.stream("/__nameid_version1.0/__substg1.0_00040102", &[]);
    let members = [
        one_off("Ana Pérez", "SMTP", "ana@acme.mx"),
        one_off("Luis", "SMTP", "luis@despacho.mx"),
        one_off("Recepción", "EX", "/o=ExchangeLabs/ou=Exchange/cn=Recipients/cn=recepcion"),
    ];
    let mut lens = Vec::new();
    for (i, m) in members.iter().enumerate() {
        lens.extend((m.len() as u32).to_le_bytes());
        lens.extend(0u32.to_le_bytes());
        w.stream(&format!("/__substg1.0_80021102-{i:08X}"), m);
    }
    w.stream("/__substg1.0_80021102", &lens);
    w.finish()
}

/// F5.1: una lista de distribución de Outlook se importa como grupo con sus miembros; los de
/// Exchange sin dirección SMTP se avisan.
#[test]
fn distribution_list_becomes_a_group() {
    let (item, _) = msg::read(&dist_list_msg(), 1 << 20).unwrap();
    let (g, dropped) = iuredesk_import::pst::map::dist_list(&item);
    assert!(g.is_group());
    assert_eq!(g.full_name, "Equipo del caso 241");
    assert_eq!(
        g.members.iter().map(|m| (m.name.as_str(), m.email.as_str())).collect::<Vec<_>>(),
        [("Ana Pérez", "ana@acme.mx"), ("Luis", "luis@despacho.mx")]
    );
    assert_eq!(dropped, 1);
    assert!(iuredesk_import::pst::map::one_off(b"corto").is_none());

    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("equipo.msg");
    std::fs::write(&f, dist_list_msg()).unwrap();
    let store = Store::open(dir.path().join("store")).unwrap();
    let r = Importer::new(&store).options(ImportOptions::default()).run(std::slice::from_ref(&f), |_| {}).unwrap();
    assert_eq!(r.counts.contacts, 1, "{r:?}");
    assert!(r.notices.iter().any(|n| n.human("es").contains("1 miembros")), "{:?}", r.notices);
    let found = store.find_contacts("Equipo", 10).unwrap();
    assert!(found.iter().any(|c| c.is_group() && c.members.len() == 2), "{found:?}");
}

#[test]
fn mail_msg_converts_to_rfc822() {
    let MsgContent::Mail(raw) = msg::convert(&mail_msg(), 1 << 20, chrono_tz::UTC).unwrap() else {
        panic!("debía ser correo")
    };
    let m = mail_parser::MessageParser::default().parse(&raw).unwrap();
    assert_eq!(m.subject(), Some("Presupuesto de la obra"));
    assert_eq!(m.from().and_then(|f| f.first()).and_then(|a| a.address()), Some("ana@example.com"));
    assert_eq!(m.to().and_then(|f| f.first()).and_then(|a| a.address()), Some("luis@example.org"));
    assert_eq!(m.cc().and_then(|f| f.first()).and_then(|a| a.address()), Some("cc@example.org"));
    assert_eq!(m.message_id(), Some("msg-1@example.com"));
    assert!(m.body_text(0).unwrap().contains("señor"));
    let names: Vec<String> = m.attachments().filter_map(|a| a.attachment_name().map(str::to_string)).collect();
    assert!(names.iter().any(|n| n == "datos.csv"), "{names:?}");
    let embedded = m.attachments().find_map(|a| a.message()).expect("mensaje incrustado");
    assert_eq!(embedded.subject(), Some("Pedido anterior"));
    let (item, dropped) = msg::read(&mail_msg(), 1 << 20).unwrap();
    assert_eq!(item.categories(), vec!["Obra".to_string()]);
    assert!(dropped.is_empty());
    // Un tope menor que el adjunto lo deja fuera y lo dice.
    let (_, dropped) = msg::read(&mail_msg(), 10).unwrap();
    assert_eq!(dropped, vec!["datos.csv".to_string()]);
}

#[test]
fn contact_msg_converts() {
    let MsgContent::Contact(c, _) = msg::convert(&contact_msg(), 1 << 20, chrono_tz::UTC).unwrap() else {
        panic!("debía ser contacto")
    };
    assert_eq!((c.given_name.as_str(), c.family_name.as_str()), ("Beatriz", "Gómez"));
    assert_eq!(c.org, "Constructora Sur");
    assert_eq!(c.emails.first().map(|e| e.value.as_str()), Some("beatriz@sur.example"));
    assert_eq!(c.phones.first().map(|p| p.value.as_str()), Some("+52 55 1234 5678"));
}

#[test]
fn import_msg_files_from_a_folder() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("Exportados");
    std::fs::create_dir(&src).unwrap();
    std::fs::write(src.join("presupuesto.msg"), mail_msg()).unwrap();
    std::fs::write(src.join("beatriz.MSG"), contact_msg()).unwrap();
    std::fs::write(src.join("roto.msg"), b"no es un msg").unwrap();
    assert_eq!(detect(&src.join("presupuesto.msg")), Some(SourceKind::OutlookMsg));
    assert_eq!(detect(&src.join("roto.msg")), None);
    let store = Store::open(dir.path().join("store")).unwrap();
    let r = Importer::new(&store).options(ImportOptions::default()).run(std::slice::from_ref(&src), |_| {}).unwrap();
    assert_eq!((r.counts.messages, r.counts.contacts), (1, 1), "{r:?}");
    // Reimportar el mismo archivo no duplica.
    let opts = ImportOptions { resume: false, ..Default::default() };
    let r2 = Importer::new(&store).options(opts).run(&[src.join("presupuesto.msg")], |_| {}).unwrap();
    assert_eq!((r2.counts.messages, r2.counts.duplicates), (0, 1), "{r2:?}");
}

#[test]
fn damaged_msg_is_an_error_not_a_panic() {
    assert!(msg::read(b"no es OLE", 1 << 20).is_err());
    let mut bad = msg::OLE_MAGIC.to_vec();
    bad.extend(std::iter::repeat_n(0xFFu8, 4096));
    assert!(msg::read(&bad, 1 << 20).is_err());
    // Truncado a la mitad.
    let good = mail_msg();
    assert!(msg::read(&good[..good.len() / 2], 1 << 20).is_err());
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]
    /// Bytes cambiados en cualquier sitio de un `.msg` válido: resultado o error, nunca pánico.
    #[test]
    fn corrupted_msg_never_panics(flips in proptest::collection::vec((0usize..200_000, proptest::num::u8::ANY), 1..40)) {
        let mut data = mail_msg();
        let n = data.len();
        for (at, b) in flips {
            if let Some(x) = data.get_mut(at % n) {
                *x = b;
            }
        }
        let _ = msg::read(&data, 1 << 20);
        let _ = msg::convert(&data, 1 << 20, chrono_tz::UTC);
    }
}
