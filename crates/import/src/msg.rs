//! Mensajes sueltos de Outlook (`.msg`, [MS-OXMSG]): un archivo compuesto OLE con las propiedades
//! MAPI del elemento, sus destinatarios y adjuntos (y mensajes incrustados) en almacenes y flujos.
//!
//! Se leen a la misma vista neutral que el PST ([`PstItem`]), así un `.msg` de correo, contacto,
//! cita, tarea o nota se convierte con [`crate::pst::map`] igual que dentro de un `.pst`.
//!
//! El archivo es hostil: tope de tamaño (lo lee entero en memoria), de flujos, destinatarios,
//! adjuntos y anidamiento; el lector de OLE (`cfb`) corre dentro de `catch_unwind` por si un
//! archivo dañado lo hace entrar en pánico.

use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::mail::Target;
use crate::pst::map::{self, Attachment, Named, Prop, PropSet, PstItem, Recipient};
use crate::report::SkipReason;
use crate::sink::{MsgMeta, Sink};

/// Destinatarios como mucho.
const MAX_RECIPIENTS: usize = 5_000;
/// Adjuntos como mucho.
const MAX_ATTACHMENTS: usize = 1_000;
/// Mensajes incrustados dentro de mensajes incrustados.
const MAX_DEPTH: usize = 4;
/// Flujos leídos por almacén.
const MAX_STREAMS: usize = 20_000;
/// Valores de una propiedad multivalor.
const MAX_MULTI: usize = 1_000;

const PROPS: &str = "__properties_version1.0";
const NAMEID: &str = "__nameid_version1.0";
const RECIP: &str = "__recip_version1.0_#";
const ATTACH: &str = "__attach_version1.0_#";
const SUBSTG: &str = "__substg1.0_";

/// Firma de un archivo compuesto OLE.
pub const OLE_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// ¿Parece un `.msg`? (firma OLE).
pub fn is_msg(data: &[u8]) -> bool {
    data.starts_with(&OLE_MAGIC)
}

type Cfb<'a> = cfb::CompoundFile<Cursor<&'a [u8]>>;

struct Reader<'a> {
    cf: Cfb<'a>,
    named: HashMap<u16, Named>,
    /// Tope de un adjunto.
    max_att: u64,
    /// Adjuntos que no cupieron (nombres).
    dropped: Vec<String>,
}

/// Lee un `.msg` entero. Devuelve el elemento y los nombres de los adjuntos que superaron
/// `max_att` (se omiten).
pub fn read(data: &[u8], max_att: u64) -> std::result::Result<(PstItem, Vec<String>), String> {
    if !is_msg(data) {
        return Err("no es un archivo de Outlook (.msg)".into());
    }
    match catch_unwind(AssertUnwindSafe(|| read_inner(data, max_att))) {
        Ok(r) => r,
        Err(_) => Err("archivo de Outlook dañado".into()),
    }
}

fn read_inner(data: &[u8], max_att: u64) -> std::result::Result<(PstItem, Vec<String>), String> {
    let cf = cfb::CompoundFile::open(Cursor::new(data)).map_err(|e| e.to_string())?;
    let mut r = Reader { cf, named: HashMap::new(), max_att, dropped: Vec::new() };
    r.named = r.named_map();
    let item = r.item("/", 32, 0);
    if item.props.is_empty() {
        return Err("el archivo no tiene propiedades de Outlook".into());
    }
    Ok((item, r.dropped))
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at.checked_add(2)?)?.try_into().ok()?))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?))
}
fn i64_at(b: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_le_bytes(b.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

fn utf16(b: &[u8]) -> String {
    let units: Vec<u16> = b.chunks_exact(2).filter_map(|c| c.try_into().ok().map(u16::from_le_bytes)).collect();
    String::from_utf16_lossy(&units).trim_end_matches('\0').to_string()
}

impl Reader<'_> {
    /// Un flujo entero, si existe y no pasa de `max` bytes.
    fn stream(&mut self, path: &str, max: u64) -> Option<Vec<u8>> {
        let len = self.cf.entry(path).ok().filter(|e| e.is_stream())?.len();
        if len > max {
            return None;
        }
        let mut s = self.cf.open_stream(path).ok()?;
        let mut out = Vec::with_capacity(usize::try_from(len).ok()?);
        s.by_ref().take(max).read_to_end(&mut out).ok()?;
        Some(out)
    }

    /// Nombres de lo que hay dentro de un almacén.
    fn children(&self, dir: &str) -> Vec<(String, bool)> {
        match self.cf.read_storage(dir) {
            Ok(it) => it.take(MAX_STREAMS).map(|e| (e.name().to_string(), e.is_storage())).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Propiedades con nombre (`__nameid_version1.0`): id 0x8000+ → clave.
    fn named_map(&mut self) -> HashMap<u16, Named> {
        let base = join("/", NAMEID);
        let cap = 16 * 1024 * 1024;
        let guids = self.stream(&join(&base, "__substg1.0_00020102"), cap).unwrap_or_default();
        let entries = self.stream(&join(&base, "__substg1.0_00030102"), cap).unwrap_or_default();
        let strings = self.stream(&join(&base, "__substg1.0_00040102"), cap).unwrap_or_default();
        let mut out = HashMap::new();
        for e in entries.chunks_exact(8).take(1_000_000) {
            let (Some(name), Some(kind), Some(index)) = (u32_at(e, 0), u16_at(e, 4), u16_at(e, 6)) else { continue };
            let gi = usize::from(kind >> 1);
            let set = match gi {
                2 => Some(PropSet::PublicStrings),
                n if n >= 3 => n
                    .checked_sub(3)
                    .and_then(|i| i.checked_mul(16))
                    .and_then(|at| guids.get(at..at.checked_add(16)?))
                    .and_then(|g| {
                        let (d1, d2, d3) = (u32_at(g, 0)?, u16_at(g, 4)?, u16_at(g, 6)?);
                        let d4: [u8; 8] = g.get(8..16)?.try_into().ok()?;
                        crate::pst::SETS
                            .iter()
                            .find(|((a, b, c, d), _)| (*a, *b, *c, *d) == (d1, d2, d3, d4))
                            .map(|(_, s)| *s)
                    }),
                _ => None,
            };
            let Some(set) = set else { continue };
            let key = if kind & 1 == 1 {
                match crate::pst::string_at(&strings, name) {
                    Some(s) => Named::Name(set, s),
                    None => continue,
                }
            } else {
                Named::Id(set, name)
            };
            out.insert(0x8000u16.saturating_add(index), key);
        }
        out
    }

    /// Propiedades de un almacén: las de tamaño fijo van en `__properties_version1.0` (tras una
    /// cabecera de `header` bytes); las de tamaño variable, cada una en su flujo `__substg1.0_…`.
    fn props(&mut self, dir: &str, header: usize) -> (BTreeMap<u16, Prop>, HashMap<Named, Prop>) {
        let mut raw: Vec<(u16, Prop)> = Vec::new();
        if let Some(table) = self.stream(&join(dir, PROPS), 4 * 1024 * 1024) {
            for e in table.get(header..).unwrap_or(&[]).chunks_exact(16) {
                let Some(tag) = u32_at(e, 0) else { continue };
                let (id, ty) = ((tag >> 16) as u16, (tag & 0xFFFF) as u16);
                let v = |at| i64_at(e, 8).map(|x| x >> at);
                let p = match ty {
                    0x0002 => u16_at(e, 8).map(|x| Prop::Int(i64::from(x as i16))),
                    0x0003 => u32_at(e, 8).map(|x| Prop::Int(i64::from(x as i32))),
                    0x0014 => v(0).map(Prop::Int),
                    0x000B => u16_at(e, 8).map(|x| Prop::Bool(x != 0)),
                    0x0040 => v(0).map(Prop::Time),
                    0x0004 => u32_at(e, 8).map(|x| Prop::Float(f64::from(f32::from_bits(x)))),
                    0x0005 | 0x0007 => v(0).map(|x| Prop::Float(f64::from_bits(x as u64))),
                    _ => None,
                };
                if let Some(p) = p {
                    raw.push((id, p));
                }
            }
        }
        let max = self.max_att.max(1024 * 1024);
        for (name, storage) in self.children(dir) {
            if storage {
                continue;
            }
            let Some(hex) = name.strip_prefix(SUBSTG) else { continue };
            // Los valores sueltos de una multivalor (`…-00000001`) se leen con su propiedad.
            if hex.len() != 8 {
                continue;
            }
            let Ok(tag) = u32::from_str_radix(hex, 16) else { continue };
            let (id, ty) = ((tag >> 16) as u16, (tag & 0xFFFF) as u16);
            let path = join(dir, &name);
            let p = match ty {
                0x001F => self.stream(&path, max).map(|b| Prop::Str(utf16(&b))),
                0x001E => self.stream(&path, max).map(|b| Prop::Str(crate::pst::text8(&b))),
                0x0102 => self.stream(&path, max).map(Prop::Bin),
                0x1102 => {
                    // Binarios multivalor: en el flujo de longitudes, 8 bytes por valor.
                    let lens = self.stream(&path, 64 * 1024).unwrap_or_default();
                    let n = (lens.len() / 8).min(iuredesk_model::MAX_GROUP_MEMBERS);
                    let mut v = Vec::new();
                    for i in 0..n {
                        if let Some(b) = self.stream(&format!("{path}-{i:08X}"), 64 * 1024) {
                            v.push(b);
                        }
                    }
                    Some(Prop::Bins(v))
                }
                0x101F | 0x101E => {
                    let lens = self.stream(&path, 64 * 1024).unwrap_or_default();
                    let n = (lens.len() / 4).min(MAX_MULTI);
                    let mut v = Vec::new();
                    for i in 0..n {
                        let part = format!("{path}-{i:08X}");
                        let Some(b) = self.stream(&part, 1024 * 1024) else { continue };
                        v.push(if ty == 0x101F { utf16(&b) } else { crate::pst::text8(&b) });
                    }
                    Some(Prop::Strs(v))
                }
                _ => None,
            };
            if let Some(p) = p {
                raw.push((id, p));
            }
        }
        let mut props = BTreeMap::new();
        let mut named = HashMap::new();
        for (id, p) in raw {
            if id >= 0x8000 {
                if let Some(k) = self.named.get(&id) {
                    named.insert(k.clone(), p);
                }
            } else {
                props.insert(id, p);
            }
        }
        (props, named)
    }

    /// Un mensaje (el del archivo o uno incrustado) con sus destinatarios y adjuntos.
    fn item(&mut self, dir: &str, header: usize, depth: usize) -> PstItem {
        let (props, named) = self.props(dir, header);
        let class = match props.get(&0x001A) {
            Some(Prop::Str(s)) => s.clone(),
            _ => String::new(),
        };
        let mut item = PstItem { class, props, named, recipients: Vec::new(), attachments: Vec::new() };
        let kids = self.children(dir);
        let mut recips: Vec<String> =
            kids.iter().filter(|(n, s)| *s && n.starts_with(RECIP)).map(|(n, _)| n.clone()).collect();
        recips.sort();
        for r in recips.into_iter().take(MAX_RECIPIENTS) {
            let (p, _) = self.props(&join(dir, &r), 8);
            item.recipients.push(recipient(&p));
        }
        let mut atts: Vec<String> =
            kids.iter().filter(|(n, s)| *s && n.starts_with(ATTACH)).map(|(n, _)| n.clone()).collect();
        atts.sort();
        for a in atts.into_iter().take(MAX_ATTACHMENTS) {
            if let Some(att) = self.attachment(&join(dir, &a), depth) {
                item.attachments.push(att);
            }
        }
        item
    }

    fn attachment(&mut self, dir: &str, depth: usize) -> Option<Attachment> {
        let (props, _) = self.props(dir, 8);
        let s = |id| match props.get(&id) {
            Some(Prop::Str(s)) => s.clone(),
            _ => String::new(),
        };
        let flag = |id| matches!(props.get(&id), Some(Prop::Bool(true)) | Some(Prop::Int(1)));
        let filename = [0x3707, 0x3704, 0x3001].into_iter().map(s).find(|n| !n.trim().is_empty()).unwrap_or_default();
        let mut out = Attachment {
            filename,
            mime: s(0x370E),
            content_id: Some(s(0x3712)).filter(|c| !c.is_empty()),
            contact_photo: flag(0x7FFF),
            hidden: flag(0x7FFE),
            ..Default::default()
        };
        let embedded = join(dir, "__substg1.0_3701000D");
        if self.cf.is_storage(&embedded) {
            if depth >= MAX_DEPTH {
                return None;
            }
            out.embedded = Some(Box::new(self.item(&embedded, 24, depth.saturating_add(1))));
            return Some(out);
        }
        match props.get(&0x3701) {
            Some(Prop::Bin(b)) => out.data = b.clone(),
            _ => {
                // Más grande que el tope (no se leyó) o sin datos (adjunto por referencia).
                let path = join(dir, "__substg1.0_37010102");
                if self.cf.entry(&path).is_ok_and(|e| e.len() > self.max_att) {
                    self.dropped.push(out.filename);
                }
                return None;
            }
        }
        if out.data.len() as u64 > self.max_att {
            self.dropped.push(out.filename);
            return None;
        }
        Some(out)
    }
}

fn recipient(p: &BTreeMap<u16, Prop>) -> Recipient {
    let s = |id| match p.get(&id) {
        Some(Prop::Str(s)) => s.clone(),
        _ => String::new(),
    };
    let n = |id| match p.get(&id) {
        Some(Prop::Int(i)) => *i,
        _ => 0,
    };
    let smtp = s(0x39FE);
    let email = if smtp.contains('@') { smtp } else { s(0x3003) };
    let email = if email.contains('@') { email } else { String::new() };
    Recipient { kind: n(0x0C15), name: s(0x3001), email, track: n(0x5FFF) }
}

/// Lo que contiene un `.msg`, ya convertido.
#[derive(Clone, Debug)]
pub enum MsgContent {
    /// Correo (u otro elemento que se muestra como mensaje: tarea, nota…), en RFC 822.
    Mail(Vec<u8>),
    /// Contacto (y su foto).
    Contact(Box<iuredesk_model::Contact>, Option<Vec<u8>>),
    /// Cita.
    Event(Box<iuredesk_model::Event>),
}

/// Convierte un `.msg` (para abrirlo sin importarlo).
pub fn convert(data: &[u8], max_att: u64, tz: chrono_tz::Tz) -> std::result::Result<MsgContent, String> {
    let (item, _) = read(data, max_att)?;
    let class = item.class.to_ascii_lowercase();
    Ok(if class.starts_with("ipm.contact") {
        let (c, photo) = map::contact(&item);
        MsgContent::Contact(Box::new(c), photo)
    } else if class.starts_with("ipm.appointment") {
        MsgContent::Event(Box::new(map::event(&item, tz).0))
    } else {
        MsgContent::Mail(map::to_rfc822(&item, 0))
    })
}

/// Importa `.msg` sueltos: el correo a la carpeta del destino; contactos, citas, tareas y notas a
/// su sitio.
pub(crate) fn import_msg_files(sink: &mut Sink<'_>, files: &[PathBuf], target: &Target) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    let account = sink.account(&target.account.0, &target.account.1)?;
    let list = target.path.last().cloned().unwrap_or_default();
    let mut folder = None;
    let max = sink.opts.max_message_bytes;
    let tz = sink.opts.time_zone;
    for f in files {
        sink.check_cancel()?;
        let loc = || f.display().to_string();
        let data = match crate::util::read_bounded(f, max) {
            Ok(d) => d,
            Err(crate::util::ReadError::TooLarge(size)) => {
                sink.advance(size);
                sink.skip(loc(), SkipReason::TooLarge { size, max });
                continue;
            }
            Err(crate::util::ReadError::Io(detail)) => {
                sink.skip(loc(), SkipReason::Io { detail });
                continue;
            }
        };
        sink.advance(data.len() as u64);
        let (item, dropped) = match read(&data, max) {
            Ok(v) => v,
            Err(detail) => {
                sink.skip(loc(), SkipReason::Malformed { detail });
                continue;
            }
        };
        for name in dropped {
            sink.skip(format!("{} › {name}", loc()), SkipReason::TooLarge { size: max.saturating_add(1), max });
        }
        let class = item.class.to_ascii_lowercase();
        if class.starts_with("ipm.contact") {
            let (c, photo) = map::contact(&item);
            sink.contact(account, &list, c, photo)?;
        } else if class.starts_with("ipm.distlist") {
            // F5.1: la lista pasa a ser un grupo de contactos.
            let (g, dropped) = map::dist_list(&item);
            if dropped > 0 {
                sink.notice(crate::report::Notice::GroupMembersWithoutAddress {
                    group: g.full_name.clone(),
                    count: dropped as u64,
                });
            }
            sink.contact(account, &list, g, None)?;
        } else if class.starts_with("ipm.appointment") {
            sink.event(account, &list, map::event(&item, tz).0)?;
        } else if class.starts_with("ipm.task") && !class.starts_with("ipm.taskrequest") {
            sink.task(account, &list, map::task(&item))?;
        } else if class.starts_with("ipm.stickynote") {
            sink.note(map::note(&item))?;
        } else {
            let id = match folder {
                Some(id) => id,
                None => {
                    let id = sink.folder(account, &target.path, target.role)?;
                    folder = Some(id);
                    id
                }
            };
            let meta = MsgMeta {
                flags: Some(map::flags(&item)),
                keywords: item.categories(),
                received: item.received(),
                dedup: Some(map::dedup_key(&item)),
            };
            sink.message(id, map::to_rfc822(&item, 0), meta, &loc)?;
        }
    }
    sink.flush()
}

/// ¿Es `.msg` por extensión y firma?
pub(crate) fn is_msg_file(p: &Path) -> bool {
    crate::util::ext(p) == "msg" && crate::util::head(p, 8) == OLE_MAGIC
}
