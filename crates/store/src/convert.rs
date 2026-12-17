//! Cifrar, descifrar o cambiar la llave de un almacén existente (P.9).
//!
//! Se escribe una copia completa en `<raíz>.converting` (redb página a página, cada blob y cada
//! archivo del índice por flujo, sin cargarlos enteros), se marca como terminada y se intercambia
//! con la original, que pasa a `<raíz>.old` y se borra. Si el proceso se corta, [`recover`] (que
//! corre al abrir) termina el intercambio o descarta la copia a medias: nunca quedan dos almacenes
//! ni uno incompleto. Si el índice de búsqueda no se puede convertir, se descarta y se reconstruye
//! al abrir (como cuando cambia su esquema).
//!
//! Nota: en SSD, borrar los archivos viejos no garantiza que sus bloques desaparezcan del disco;
//! para eso está el cifrado de disco del sistema.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::Store;
use crate::cipher::{self, EncReader, EncWriter, Keys, MARKER_FILE, StoreKey, Xts};
use crate::error::{Result, StoreError};

/// Copia completa lista para el intercambio.
const COMPLETE: &str = ".conversion-complete";
/// Trozo de copia de `meta.redb` (múltiplo de 16).
const REDB_CHUNK: usize = 1024 * 1024;
/// Tope de archivos recorridos por carpeta (todo dato del disco es hostil).
const MAX_ENTRIES: usize = 10_000_000;

fn sibling(root: &Path, suffix: &str) -> PathBuf {
    let mut name = root.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(suffix);
    root.with_file_name(name)
}

/// Termina o deshace una conversión interrumpida.
pub(crate) fn recover(root: &Path) -> Result<()> {
    let tmp = sibling(root, ".converting");
    let old = sibling(root, ".old");
    if !root.exists() && tmp.join(COMPLETE).is_file() {
        fs::rename(&tmp, root)?;
    }
    if tmp.exists() {
        fs::remove_dir_all(&tmp)?;
    }
    if old.exists() && root.exists() {
        fs::remove_dir_all(&old)?;
    }
    let done = root.join(COMPLETE);
    if done.is_file() {
        fs::remove_file(done)?;
    }
    Ok(())
}

/// Dónde va la escritura: el archivo tal cual o cifrado.
enum Sink {
    Plain(fs::File),
    Enc(Box<EncWriter<fs::File>>),
}

impl Sink {
    fn create(path: &Path, xts: Option<&Arc<Xts>>) -> io::Result<Self> {
        let f = fs::File::create(path)?;
        Ok(match xts {
            Some(x) => Sink::Enc(Box::new(EncWriter::new(f, Arc::clone(x))?)),
            None => Sink::Plain(f),
        })
    }

    fn finish(self) -> io::Result<()> {
        match self {
            Sink::Plain(mut f) => f.flush(),
            Sink::Enc(mut w) => w.finish(),
        }
    }
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Sink::Plain(f) => f.write(buf),
            Sink::Enc(w) => w.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Sink::Plain(f) => f.flush(),
            Sink::Enc(w) => w.flush(),
        }
    }
}

fn source(path: &Path, xts: Option<&Arc<Xts>>) -> io::Result<Box<dyn Read>> {
    Ok(match xts {
        Some(x) => Box::new(EncReader::open(path, Arc::clone(x))?),
        None => Box::new(fs::File::open(path)?),
    })
}

/// Contador de bytes para el avance.
struct Progress<'a> {
    done: u64,
    total: u64,
    report: &'a mut dyn FnMut(u64, u64),
}

impl Progress<'_> {
    fn add(&mut self, n: u64) {
        self.done = self.done.saturating_add(n).min(self.total);
        (self.report)(self.done, self.total);
    }
}

impl Store {
    /// `true` si el almacén de `root` está cifrado.
    pub fn is_encrypted_at(root: impl AsRef<Path>) -> bool {
        cipher::is_encrypted(root.as_ref())
    }

    /// Convierte el almacén de `root` (cerrado) de la llave `from` a la llave `to` (`None` = sin
    /// cifrar): cifrar, descifrar o cambiar de llave. `progress` recibe (bytes hechos, total).
    /// Si ya está como se pide, no hace nada. Si falla, el almacén queda como estaba.
    pub fn convert(
        root: impl AsRef<Path>,
        from: Option<&StoreKey>,
        to: Option<&StoreKey>,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<()> {
        let root = root.as_ref();
        recover(root)?;
        if !root.join("meta.redb").is_file() {
            return Err(StoreError::Invalid("no hay almacén que convertir".into()));
        }
        // Abrirlo comprueba la llave, aplica migraciones y repara un cierre brusco.
        drop(Store::open_with_key(root, from)?);
        let src = if cipher::is_encrypted(root) { from.map(Keys::new) } else { None };
        let dst = to.map(Keys::new);
        match (&src, from, to) {
            (None, _, None) => return Ok(()),
            (Some(_), Some(a), Some(b)) if a == b => return Ok(()),
            _ => {}
        }
        let tmp = sibling(root, ".converting");
        if tmp.exists() {
            fs::remove_dir_all(&tmp)?;
        }
        fs::create_dir_all(&tmp)?;
        let total = crate::blob::dir_size(root, 3);
        let mut p = Progress { done: 0, total: total.max(1), report: progress };
        let r = copy_all(root, &tmp, src.as_ref(), dst.as_ref(), to, &mut p);
        if let Err(e) = r {
            let _ = fs::remove_dir_all(&tmp);
            return Err(e);
        }
        let old = sibling(root, ".old");
        fs::rename(root, &old)?;
        if let Err(e) = fs::rename(&tmp, root) {
            let _ = fs::rename(&old, root);
            let _ = fs::remove_dir_all(&tmp);
            return Err(e.into());
        }
        // Comprobación final antes de soltar el original.
        if let Err(e) = Store::open_with_key(root, to) {
            let _ = fs::rename(root, &tmp);
            let _ = fs::rename(&old, root);
            let _ = fs::remove_dir_all(&tmp);
            let _ = recover(root);
            return Err(e);
        }
        recover(root)?;
        Ok(())
    }
}

fn copy_all(
    root: &Path,
    tmp: &Path,
    src: Option<&Keys>,
    dst: Option<&Keys>,
    to: Option<&StoreKey>,
    p: &mut Progress<'_>,
) -> Result<()> {
    copy_redb(&root.join("meta.redb"), &tmp.join("meta.redb"), src.map(|k| &*k.redb), dst.map(|k| &*k.redb), p)?;
    copy_blobs(&root.join("blobs"), &tmp.join("blobs"), src, dst, p)?;
    // El índice se puede regenerar: si algo falla, se descarta y se reconstruye al abrir.
    let search = tmp.join("search");
    let src_files = src.map(|k| &k.files);
    let dst_files = dst.map(|k| &k.files);
    if copy_search(&root.join("search"), &search, src_files, dst_files, p).is_err() {
        let _ = fs::remove_dir_all(&search);
    }
    // Lo demás de la raíz, tal cual.
    for e in fs::read_dir(root)?.flatten().take(MAX_ENTRIES) {
        let name = e.file_name();
        let n = name.to_string_lossy();
        if matches!(n.as_ref(), "meta.redb" | "blobs" | "search" | MARKER_FILE | COMPLETE) {
            continue;
        }
        copy_plain(&e.path(), &tmp.join(&name), 4)?;
    }
    if let Some(k) = to {
        cipher::write_marker(tmp, k)?;
    }
    fs::File::create(tmp.join(COMPLETE))?.sync_all()?;
    Ok(())
}

/// Copia sin transformar (archivos ajenos al almacén, si los hubiera).
fn copy_plain(from: &Path, to: &Path, depth: u32) -> Result<()> {
    let md = fs::symlink_metadata(from)?;
    if md.is_file() {
        fs::copy(from, to)?;
    } else if md.is_dir() && depth > 0 {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)?.flatten().take(MAX_ENTRIES) {
            copy_plain(&e.path(), &to.join(e.file_name()), depth - 1)?;
        }
    }
    Ok(())
}

fn copy_redb(from: &Path, to: &Path, src: Option<&Xts>, dst: Option<&Xts>, p: &mut Progress<'_>) -> Result<()> {
    let mut r = fs::File::open(from)?;
    let len = r.metadata()?.len();
    if !len.is_multiple_of(16) {
        return Err(StoreError::Corrupt("meta.redb con un tamaño inesperado".into()));
    }
    let mut w = fs::File::create(to)?;
    let mut buf = vec![0u8; REDB_CHUNK];
    let mut offset = 0u64;
    while offset < len {
        let n = usize::try_from((len - offset).min(REDB_CHUNK as u64)).unwrap_or(REDB_CHUNK);
        let chunk = buf.get_mut(..n).ok_or_else(|| StoreError::Invalid("búfer".into()))?;
        r.read_exact(chunk)?;
        if let Some(x) = src {
            decrypt_keep_zero(x, offset, chunk)?;
        }
        if let Some(x) = dst {
            x.apply(true, 0, offset, chunk)?;
        }
        w.write_all(chunk)?;
        offset = offset.saturating_add(n as u64);
        p.add(n as u64);
    }
    w.sync_all()?;
    Ok(())
}

/// Lo mismo que lee el *backend* de redb: los bloques en ceros son espacio sin escribir.
fn decrypt_keep_zero(x: &Xts, offset: u64, buf: &mut [u8]) -> io::Result<()> {
    let zero: Vec<bool> = buf.chunks_exact(16).map(|b| b.iter().all(|&v| v == 0)).collect();
    x.apply(false, 0, offset, buf)?;
    for (b, z) in buf.chunks_exact_mut(16).zip(zero) {
        if z {
            b.fill(0);
        }
    }
    Ok(())
}

fn hex_name(name: &str) -> Option<[u8; 32]> {
    if name.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, o) in out.iter_mut().enumerate() {
        *o = u8::from_str_radix(name.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

fn to_hex(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Huella del contenido de un blob (formato `IDB` de [`crate::blob`]) leyéndolo por flujo.
fn blob_hash(mut r: Box<dyn Read>) -> Result<[u8; 32]> {
    let mut header = [0u8; 12];
    r.read_exact(&mut header)?;
    if header.get(..3) != Some(b"IDB".as_slice()) {
        return Err(StoreError::Corrupt("cabecera de blob desconocida".into()));
    }
    let size = u64::from_le_bytes(header.get(4..12).and_then(|s| s.try_into().ok()).unwrap_or([0; 8]));
    let mut h = Sha256::new();
    let n = match header.get(3).copied() {
        Some(0) => io::copy(&mut r.take(size.saturating_add(1)), &mut HashWrite(&mut h))?,
        Some(1) => {
            let dec =
                ruzstd::decoding::StreamingDecoder::new(r).map_err(|e| StoreError::Corrupt(format!("zstd: {e}")))?;
            io::copy(&mut dec.take(size.saturating_add(1)), &mut HashWrite(&mut h))?
        }
        _ => return Err(StoreError::Corrupt("códec de blob desconocido".into())),
    };
    if n != size {
        return Err(StoreError::Corrupt("tamaño de blob incorrecto".into()));
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&h.finalize());
    Ok(out)
}

struct HashWrite<'a>(&'a mut Sha256);

impl Write for HashWrite<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn copy_blobs(from: &Path, to: &Path, src: Option<&Keys>, dst: Option<&Keys>, p: &mut Progress<'_>) -> Result<()> {
    fs::create_dir_all(to.join("tmp"))?;
    let Ok(shards) = fs::read_dir(from) else { return Ok(()) };
    for shard in shards.flatten().take(MAX_ENTRIES) {
        if shard.file_name() == "tmp" || !shard.path().is_dir() {
            continue;
        }
        for e in fs::read_dir(shard.path())?.flatten().take(MAX_ENTRIES) {
            let path = e.path();
            let len = e.metadata().map(|m| m.len()).unwrap_or(0);
            let name = e.file_name().to_string_lossy().into_owned();
            // Sin cifrar, el nombre ya es la huella; cifrado, hay que leer el contenido.
            let hash = match src {
                None => hex_name(&name),
                Some(k) => Some(blob_hash(source(&path, Some(&k.files))?)?),
            };
            let Some(hash) = hash else { continue };
            let out_name = match dst {
                Some(k) => to_hex(&k.blob_name(&hash)),
                None => to_hex(&hash),
            };
            let dir = to.join(out_name.get(..2).unwrap_or("00"));
            fs::create_dir_all(&dir)?;
            let mut r = source(&path, src.map(|k| &k.files))?;
            let mut w = Sink::create(&dir.join(&out_name), dst.map(|k| &k.files))?;
            io::copy(&mut r, &mut w)?;
            w.finish()?;
            p.add(len);
        }
    }
    Ok(())
}

fn copy_search(
    from: &Path,
    to: &Path,
    src: Option<&Arc<Xts>>,
    dst: Option<&Arc<Xts>>,
    p: &mut Progress<'_>,
) -> Result<()> {
    fs::create_dir_all(to)?;
    let Ok(rd) = fs::read_dir(from) else { return Ok(()) };
    for e in rd.flatten().take(MAX_ENTRIES) {
        let path = e.path();
        let name = e.file_name();
        let n = name.to_string_lossy();
        if !path.is_file() || n.starts_with(".tantivy") {
            continue;
        }
        let len = e.metadata().map(|m| m.len()).unwrap_or(0);
        if n == "iuredesk-schema" {
            fs::copy(&path, to.join(&name))?;
        } else {
            let mut r = source(&path, src)?;
            let mut w = Sink::create(&to.join(&name), dst)?;
            io::copy(&mut r, &mut w)?;
            w.finish()?;
        }
        p.add(len);
    }
    Ok(())
}
