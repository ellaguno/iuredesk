//! Cifrado opcional del almacén local (P.9, PLAN.md §9).
//!
//! **Qué protege:** una copia de la carpeta de datos (respaldo, carpeta sincronizada en la nube,
//! disco robado con la sesión cerrada). La llave vive en el llavero del sistema (la guarda la capa
//! de cuentas); este crate solo la recibe. No protege de quien ya usa la sesión del usuario.
//!
//! **Cómo:** AES-256-XTS (IEEE 1619), el modo del cifrado de disco, con dos llaves derivadas de la
//! llave del almacén con HMAC-SHA256. XTS no cambia el tamaño ni la posición de los datos, así que:
//! - `meta.redb` se cifra en el *backend* de almacenamiento de redb ([`EncBackend`]): todo el
//!   archivo, cabecera, claves y valores incluidos, sin tocar el resto del crate;
//! - los blobs y los archivos del índice tantivy usan el formato de archivo cifrado
//!   ([`EncWriter`], [`decrypt_file`]): cabecera con un identificador de archivo aleatorio que entra
//!   en el *tweak* (dos archivos iguales no se parecen cifrados) y un epílogo con el tamaño real.
//!
//! Unidad de datos de 4 KiB (el tamaño de página de redb) y bloques de 16 bytes: cada bloque se
//! cifra por separado con su *tweak*, así que una escritura de 320 bytes en la cabecera de redb no
//! obliga a leer y reescribir la página entera. XTS no autentica: la integridad la dan la huella
//! SHA-256 de cada blob y las comprobaciones de redb y tantivy, como sin cifrar.
//!
//! Los nombres de los blobs dejan de ser su SHA-256 (que delataría si el usuario tiene un archivo
//! conocido): pasan a ser un HMAC de la huella con una llave derivada.

use std::fmt;
use std::io::{self, Read, Write};
use std::ops::Bound;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use aes::Aes256;
use aes::cipher::generic_array::GenericArray;
use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use hmac::{Hmac, Mac};
use redb::StorageBackend;
use redb::backends::FileBackend;
use sha2::Sha256;
use zeroize::Zeroize;

use crate::error::{Result, StoreError};

/// Bytes de la llave del almacén.
pub const STORE_KEY_LEN: usize = 32;
/// Unidad de datos de XTS (el *tweak* cambia con cada unidad).
const UNIT: u64 = 4096;
/// Bloque de AES.
const BLOCK: usize = 16;

/// Archivo que marca un almacén cifrado y comprueba la llave.
pub(crate) const MARKER_FILE: &str = "encryption";
const MARKER_MAGIC: &[u8; 4] = b"IDXK";
const MARKER_VERSION: u8 = 1;
const MARKER_LEN: usize = 4 + 4 + 32;

/// Cabecera del formato de archivo cifrado: `IDXF` + versión + 3 reservados + id (u64 LE).
pub(crate) const FILE_HEADER: usize = 16;
/// Epílogo: tamaño real (u64 LE) + `IDXT` + 4 reservados.
pub(crate) const FILE_TRAILER: usize = 16;
const FILE_MAGIC: &[u8; 4] = b"IDXF";
const FILE_VERSION: u8 = 1;
const TRAILER_MAGIC: &[u8; 4] = b"IDXT";
/// Lo que el escritor junta antes de cifrar y escribir.
const WRITE_CHUNK: usize = 64 * 1024;

/// Llave del almacén (32 bytes aleatorios). Se borra de la memoria al soltarla.
#[derive(Clone, PartialEq, Eq)]
pub struct StoreKey([u8; STORE_KEY_LEN]);

impl StoreKey {
    /// Llave nueva del generador del sistema.
    pub fn generate() -> Result<Self> {
        let mut k = [0u8; STORE_KEY_LEN];
        getrandom::getrandom(&mut k).map_err(|e| StoreError::Invalid(format!("sin azar del sistema: {e}")))?;
        Ok(Self(k))
    }

    /// Desde sus bytes.
    pub fn from_bytes(bytes: [u8; STORE_KEY_LEN]) -> Self {
        Self(bytes)
    }

    /// En hexadecimal (para guardarla en el llavero).
    pub fn to_hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Desde hexadecimal; `None` si no son 64 dígitos.
    pub fn from_hex(s: &str) -> Option<Self> {
        let s = s.trim();
        if s.len() != STORE_KEY_LEN * 2 || !s.is_ascii() {
            return None;
        }
        let mut k = [0u8; STORE_KEY_LEN];
        for (i, out) in k.iter_mut().enumerate() {
            let pair = s.get(i * 2..i * 2 + 2)?;
            *out = u8::from_str_radix(pair, 16).ok()?;
        }
        Some(Self(k))
    }

    fn derive(&self, label: &str) -> [u8; 32] {
        hmac(&self.0, &[b"iuredesk-store/", label.as_bytes()])
    }
}

impl Drop for StoreKey {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl fmt::Debug for StoreKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("StoreKey(…)")
    }
}

fn hmac(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    // HMAC acepta llaves de cualquier tamaño: no falla.
    let Ok(mut m) = <Hmac<Sha256> as Mac>::new_from_slice(key) else { return [0; 32] };
    for p in parts {
        m.update(p);
    }
    let mut out = [0u8; 32];
    out.copy_from_slice(&m.finalize().into_bytes());
    out
}

/// AES-256-XTS por bloques (IEEE 1619). El *tweak* de la unidad `n` del archivo `id` es
/// `n` (u64 LE) seguido de `id` (u64 LE); con `id = 0` coincide con el estándar.
pub(crate) struct Xts {
    data: Aes256,
    tweak: Aes256,
}

impl fmt::Debug for Xts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Xts(…)")
    }
}

/// Multiplica el *tweak* por α en GF(2¹²⁸) (orden de bytes little-endian, como el estándar).
fn mul_alpha(t: u128) -> u128 {
    let carry = t >> 127;
    (t << 1) ^ (carry * 0x87)
}

impl Xts {
    /// Desde las dos llaves AES-256 (datos y *tweak*).
    pub(crate) fn from_keys(data: &[u8; 32], tweak: &[u8; 32]) -> Self {
        Self { data: Aes256::new(GenericArray::from_slice(data)), tweak: Aes256::new(GenericArray::from_slice(tweak)) }
    }

    /// Las llaves de un uso (`redb`, `files`) derivadas de la llave del almacén.
    pub(crate) fn derived(key: &StoreKey, usage: &str) -> Self {
        let mut d = key.derive(&format!("{usage}/data"));
        let mut t = key.derive(&format!("{usage}/tweak"));
        let x = Self::from_keys(&d, &t);
        d.zeroize();
        t.zeroize();
        x
    }

    /// Cifra (o descifra) `buf`, que empieza en el desplazamiento `offset` del archivo `id`.
    /// `offset` y el largo de `buf` deben ser múltiplos de 16.
    pub(crate) fn apply(&self, encrypt: bool, id: u64, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if !offset.is_multiple_of(BLOCK as u64) || !buf.len().is_multiple_of(BLOCK) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "XTS: bloque desalineado"));
        }
        let mut pos = offset;
        let mut rest = buf;
        while !rest.is_empty() {
            let unit = pos / UNIT;
            let in_unit = pos % UNIT;
            let room = usize::try_from(UNIT - in_unit).unwrap_or(BLOCK);
            let take = rest.len().min(room);
            let (chunk, tail) = rest.split_at_mut(take);
            let mut seed = [0u8; BLOCK];
            if let Some(d) = seed.get_mut(..8) {
                d.copy_from_slice(&unit.to_le_bytes());
            }
            if let Some(d) = seed.get_mut(8..) {
                d.copy_from_slice(&id.to_le_bytes());
            }
            let mut tb = GenericArray::from(seed);
            self.tweak.encrypt_block(&mut tb);
            let mut t = u128::from_le_bytes(tb.into());
            for _ in 0..in_unit / BLOCK as u64 {
                t = mul_alpha(t);
            }
            let mut tweaks = Vec::with_capacity(take / BLOCK);
            let mut blocks = Vec::with_capacity(take / BLOCK);
            for c in chunk.chunks_exact(BLOCK) {
                let mut b = [0u8; BLOCK];
                b.copy_from_slice(c);
                let x = u128::from_le_bytes(b) ^ t;
                blocks.push(GenericArray::from(x.to_le_bytes()));
                tweaks.push(t);
                t = mul_alpha(t);
            }
            if encrypt {
                self.data.encrypt_blocks(&mut blocks);
            } else {
                self.data.decrypt_blocks(&mut blocks);
            }
            for ((c, b), t) in chunk.chunks_exact_mut(BLOCK).zip(blocks).zip(tweaks) {
                let x = u128::from_le_bytes(b.into()) ^ t;
                c.copy_from_slice(&x.to_le_bytes());
            }
            pos = pos.saturating_add(take as u64);
            rest = tail;
        }
        Ok(())
    }
}

/// Llaves de un almacén cifrado.
#[derive(Debug)]
pub(crate) struct Keys {
    /// `meta.redb`.
    pub(crate) redb: Arc<Xts>,
    /// Blobs e índice de búsqueda.
    pub(crate) files: Arc<Xts>,
    /// Nombres de los blobs.
    names: [u8; 32],
}

impl Keys {
    pub(crate) fn new(key: &StoreKey) -> Self {
        Self {
            redb: Arc::new(Xts::derived(key, "redb")),
            files: Arc::new(Xts::derived(key, "files")),
            names: key.derive("blob-names"),
        }
    }

    /// Nombre en disco de un blob (HMAC de su huella).
    pub(crate) fn blob_name(&self, hash: &[u8; 32]) -> [u8; 32] {
        hmac(&self.names, &[hash])
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        self.names.zeroize();
    }
}

fn check_value(key: &StoreKey) -> [u8; 32] {
    key.derive("check")
}

/// `true` si `root` es un almacén cifrado.
pub(crate) fn is_encrypted(root: &Path) -> bool {
    root.join(MARKER_FILE).is_file()
}

/// Escribe la marca de almacén cifrado con la comprobación de `key`.
pub(crate) fn write_marker(root: &Path, key: &StoreKey) -> Result<()> {
    let mut out = Vec::with_capacity(MARKER_LEN);
    out.extend_from_slice(MARKER_MAGIC);
    out.extend_from_slice(&[MARKER_VERSION, 0, 0, 0]);
    out.extend_from_slice(&check_value(key));
    let tmp = root.join(format!("{MARKER_FILE}.tmp"));
    std::fs::write(&tmp, &out)?;
    std::fs::rename(&tmp, root.join(MARKER_FILE))?;
    Ok(())
}

/// Comprueba que `key` sea la del almacén `root` (que tiene marca).
pub(crate) fn verify_marker(root: &Path, key: &StoreKey) -> Result<()> {
    let bytes = std::fs::read(root.join(MARKER_FILE))?;
    if bytes.len() != MARKER_LEN || bytes.get(..4) != Some(MARKER_MAGIC.as_slice()) {
        return Err(StoreError::Corrupt("marca de cifrado dañada".into()));
    }
    if bytes.get(4).copied() != Some(MARKER_VERSION) {
        return Err(StoreError::Invalid("formato de cifrado de una versión más nueva".into()));
    }
    // Comparación sin atajos (tiempo constante).
    let want = check_value(key);
    let diff = bytes.get(8..).unwrap_or(&[]).iter().zip(want.iter()).fold(0u8, |acc, (a, b)| acc | (a ^ b));
    if diff != 0 {
        return Err(StoreError::WrongKey);
    }
    Ok(())
}

// ---------------------------------------------------------------- redb

/// *Backend* de redb que cifra el archivo entero con XTS (id de archivo 0).
///
/// redb escribe páginas de 4 KiB alineadas y la cabecera (320 bytes en el desplazamiento 0); las
/// escrituras desalineadas a 16 bytes, si las hubiera, se resuelven leyendo y reescribiendo los
/// bloques de los bordes bajo un candado. Lo que `set_len` agranda queda en ceros en disco: un
/// bloque cifrado todo en ceros se lee como ceros (que un bloque cifrado real lo sea tiene
/// probabilidad 2⁻¹²⁸).
#[derive(Debug)]
pub(crate) struct EncBackend {
    inner: FileBackend,
    xts: Arc<Xts>,
    edge: Mutex<()>,
}

impl EncBackend {
    pub(crate) fn open(path: &Path, xts: Arc<Xts>) -> Result<Self> {
        let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let inner = FileBackend::new(file)?;
        Ok(Self { inner, xts, edge: Mutex::new(()) })
    }

    /// Lee y descifra bloques alineados.
    fn read_aligned(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        self.inner.read(offset, out)?;
        decrypt_keep_zero(&self.xts, 0, offset, out)
    }
}

/// Descifra; los bloques todo en ceros (espacio recién reservado) se quedan en ceros.
fn decrypt_keep_zero(xts: &Xts, id: u64, offset: u64, buf: &mut [u8]) -> io::Result<()> {
    let zero: Vec<bool> = buf.chunks_exact(BLOCK).map(|b| b.iter().all(|&x| x == 0)).collect();
    if zero.iter().all(|&z| z) {
        return Ok(());
    }
    xts.apply(false, id, offset, buf)?;
    for (b, z) in buf.chunks_exact_mut(BLOCK).zip(zero) {
        if z {
            b.fill(0);
        }
    }
    Ok(())
}

fn align_down(x: u64) -> u64 {
    x & !(BLOCK as u64 - 1)
}

fn align_up(x: u64) -> Option<u64> {
    x.checked_add(BLOCK as u64 - 1).map(align_down)
}

impl StorageBackend for EncBackend {
    fn len(&self) -> io::Result<u64> {
        self.inner.len()
    }

    fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        let len = out.len() as u64;
        if offset.is_multiple_of(BLOCK as u64) && len.is_multiple_of(BLOCK as u64) {
            return self.read_aligned(offset, out);
        }
        let end = offset.checked_add(len).ok_or_else(|| io::Error::other("desplazamiento fuera de rango"))?;
        let start = align_down(offset);
        let stop = align_up(end).ok_or_else(|| io::Error::other("desplazamiento fuera de rango"))?;
        let mut buf = vec![0u8; usize::try_from(stop - start).map_err(io::Error::other)?];
        self.read_aligned(start, &mut buf)?;
        let skip = usize::try_from(offset - start).map_err(io::Error::other)?;
        let src = buf.get(skip..skip.saturating_add(out.len())).ok_or_else(|| io::Error::other("lectura corta"))?;
        out.copy_from_slice(src);
        Ok(())
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.inner.set_len(len)
    }

    fn sync_data(&self) -> io::Result<()> {
        self.inner.sync_data()
    }

    fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        let len = data.len() as u64;
        if offset.is_multiple_of(BLOCK as u64) && len.is_multiple_of(BLOCK as u64) {
            let mut buf = data.to_vec();
            self.xts.apply(true, 0, offset, &mut buf)?;
            return self.inner.write(offset, &buf);
        }
        // Bordes desalineados: leer, mezclar y reescribir bajo candado.
        let _g = self.edge.lock().unwrap_or_else(PoisonError::into_inner);
        let end = offset.checked_add(len).ok_or_else(|| io::Error::other("desplazamiento fuera de rango"))?;
        let start = align_down(offset);
        let stop = align_up(end).ok_or_else(|| io::Error::other("desplazamiento fuera de rango"))?;
        let mut buf = vec![0u8; usize::try_from(stop - start).map_err(io::Error::other)?];
        let file_len = self.inner.len()?;
        // Lo que ya existe del bloque se conserva; más allá del final, ceros.
        let have = file_len.saturating_sub(start).min(stop - start);
        let have_aligned = align_down(have);
        if have_aligned > 0
            && let Some(dst) = buf.get_mut(..usize::try_from(have_aligned).map_err(io::Error::other)?)
        {
            self.read_aligned(start, dst)?;
        }
        let skip = usize::try_from(offset - start).map_err(io::Error::other)?;
        buf.get_mut(skip..skip.saturating_add(data.len()))
            .ok_or_else(|| io::Error::other("escritura corta"))?
            .copy_from_slice(data);
        self.xts.apply(true, 0, start, &mut buf)?;
        self.inner.write(start, &buf)
    }

    fn close(&self) -> io::Result<()> {
        self.inner.close()
    }

    fn try_lock_range(&self, start: Bound<u64>, end: Bound<u64>) -> std::result::Result<bool, redb::BackendError> {
        self.inner.try_lock_range(start, end)
    }

    fn try_lock_shared_range(
        &self,
        start: Bound<u64>,
        end: Bound<u64>,
    ) -> std::result::Result<bool, redb::BackendError> {
        self.inner.try_lock_shared_range(start, end)
    }

    fn lock_range(&self, start: Bound<u64>, end: Bound<u64>) -> std::result::Result<(), redb::BackendError> {
        self.inner.lock_range(start, end)
    }

    fn lock_shared_range(&self, start: Bound<u64>, end: Bound<u64>) -> std::result::Result<(), redb::BackendError> {
        self.inner.lock_shared_range(start, end)
    }

    fn unlock_range(&self, start: Bound<u64>, end: Bound<u64>) -> std::result::Result<(), redb::BackendError> {
        self.inner.unlock_range(start, end)
    }

    fn query_lock_range(&self, start: Bound<u64>, end: Bound<u64>) -> std::result::Result<bool, redb::BackendError> {
        self.inner.query_lock_range(start, end)
    }
}

// ---------------------------------------------------------------- formato de archivo

fn new_file_id() -> io::Result<u64> {
    let mut b = [0u8; 8];
    getrandom::getrandom(&mut b).map_err(|e| io::Error::other(e.to_string()))?;
    // El 0 es de redb.
    Ok(u64::from_le_bytes(b).max(1))
}

/// Escritor del formato de archivo cifrado. Hay que llamar a [`EncWriter::finish`] al terminar:
/// escribe el último bloque y el epílogo.
pub(crate) struct EncWriter<W: Write> {
    pub(crate) inner: W,
    xts: Arc<Xts>,
    id: u64,
    /// Bytes de texto ya cifrados y escritos (múltiplo de 16).
    done: u64,
    buf: Vec<u8>,
    finished: bool,
}

impl<W: Write> EncWriter<W> {
    pub(crate) fn new(mut inner: W, xts: Arc<Xts>) -> io::Result<Self> {
        let id = new_file_id()?;
        let mut header = [0u8; FILE_HEADER];
        if let Some(d) = header.get_mut(..4) {
            d.copy_from_slice(FILE_MAGIC);
        }
        if let Some(d) = header.get_mut(4) {
            *d = FILE_VERSION;
        }
        if let Some(d) = header.get_mut(8..) {
            d.copy_from_slice(&id.to_le_bytes());
        }
        inner.write_all(&header)?;
        Ok(Self { inner, xts, id, done: 0, buf: Vec::with_capacity(WRITE_CHUNK), finished: false })
    }

    fn flush_blocks(&mut self, all: bool) -> io::Result<()> {
        let n = if all { self.buf.len() } else { self.buf.len() & !(BLOCK - 1) };
        if n == 0 {
            return Ok(());
        }
        let mut chunk: Vec<u8> = self.buf.drain(..n).collect();
        let padded = align_up(chunk.len() as u64).ok_or_else(|| io::Error::other("archivo demasiado grande"))?;
        chunk.resize(usize::try_from(padded).map_err(io::Error::other)?, 0);
        self.xts.apply(true, self.id, self.done, &mut chunk)?;
        self.inner.write_all(&chunk)?;
        self.done = self.done.saturating_add(chunk.len() as u64);
        Ok(())
    }

    /// Escribe lo pendiente y el epílogo. Llamarla dos veces no hace nada.
    pub(crate) fn finish(&mut self) -> io::Result<()> {
        if self.finished {
            return Ok(());
        }
        let real = self.done.saturating_add(self.buf.len() as u64);
        self.flush_blocks(true)?;
        let mut trailer = [0u8; FILE_TRAILER];
        if let Some(d) = trailer.get_mut(..8) {
            d.copy_from_slice(&real.to_le_bytes());
        }
        if let Some(d) = trailer.get_mut(8..12) {
            d.copy_from_slice(TRAILER_MAGIC);
        }
        self.inner.write_all(&trailer)?;
        self.inner.flush()?;
        self.finished = true;
        Ok(())
    }
}

impl<W: Write> Write for EncWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.finished {
            return Err(io::Error::other("archivo cifrado ya cerrado"));
        }
        self.buf.extend_from_slice(data);
        if self.buf.len() >= WRITE_CHUNK {
            self.flush_blocks(false)?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        // Los bloques incompletos esperan a `finish`.
        self.inner.flush()
    }
}

/// Cabecera y epílogo de un archivo cifrado: `(id, tamaño real)`.
pub(crate) fn parse_frame(header: &[u8], trailer: &[u8], file_len: u64) -> io::Result<(u64, u64)> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "archivo cifrado dañado");
    if header.len() != FILE_HEADER || trailer.len() != FILE_TRAILER {
        return Err(bad());
    }
    if header.get(..4) != Some(FILE_MAGIC.as_slice()) || trailer.get(8..12) != Some(TRAILER_MAGIC.as_slice()) {
        return Err(bad());
    }
    if header.get(4).copied() != Some(FILE_VERSION) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "archivo cifrado de una versión más nueva"));
    }
    let id = u64::from_le_bytes(header.get(8..16).and_then(|s| s.try_into().ok()).ok_or_else(bad)?);
    let real = u64::from_le_bytes(trailer.get(..8).and_then(|s| s.try_into().ok()).ok_or_else(bad)?);
    let body = file_len.checked_sub((FILE_HEADER + FILE_TRAILER) as u64).ok_or_else(bad)?;
    if !body.is_multiple_of(BLOCK as u64) || align_up(real) != Some(body) {
        return Err(bad());
    }
    Ok((id, real))
}

/// Descifra un archivo entero ya leído (en el mismo búfer).
pub(crate) fn decrypt_file(xts: &Xts, mut bytes: Vec<u8>) -> io::Result<Vec<u8>> {
    let len = bytes.len();
    let header = bytes.get(..FILE_HEADER).unwrap_or(&[]).to_vec();
    let trailer = bytes.get(len.saturating_sub(FILE_TRAILER)..).unwrap_or(&[]).to_vec();
    let (id, real) = parse_frame(&header, &trailer, len as u64)?;
    bytes.truncate(len.saturating_sub(FILE_TRAILER));
    bytes.drain(..FILE_HEADER.min(bytes.len()));
    xts.apply(false, id, 0, &mut bytes)?;
    bytes.truncate(usize::try_from(real).map_err(io::Error::other)?);
    Ok(bytes)
}

/// Cifra unos datos enteros en el formato de archivo.
pub(crate) fn encrypt_bytes(xts: &Arc<Xts>, data: &[u8]) -> io::Result<Vec<u8>> {
    let mut w = EncWriter::new(Vec::with_capacity(data.len().saturating_add(64)), Arc::clone(xts))?;
    w.write_all(data)?;
    w.finish()?;
    Ok(std::mem::take(&mut w.inner))
}

/// Lector por flujo de un archivo cifrado (para convertir el almacén sin cargarlo entero).
pub(crate) struct EncReader {
    file: std::fs::File,
    xts: Arc<Xts>,
    id: u64,
    /// Tamaño real.
    real: u64,
    /// Bytes de texto ya entregados.
    pos: u64,
    /// Texto descifrado pendiente de entregar.
    buf: Vec<u8>,
    at: usize,
}

impl EncReader {
    pub(crate) fn open(path: &Path, xts: Arc<Xts>) -> io::Result<Self> {
        use std::io::{Seek, SeekFrom};
        let mut file = std::fs::File::open(path)?;
        let len = file.metadata()?.len();
        let mut header = [0u8; FILE_HEADER];
        file.read_exact(&mut header)?;
        let mut trailer = [0u8; FILE_TRAILER];
        file.seek(SeekFrom::Start(len.saturating_sub(FILE_TRAILER as u64)))?;
        file.read_exact(&mut trailer)?;
        let (id, real) = parse_frame(&header, &trailer, len)?;
        file.seek(SeekFrom::Start(FILE_HEADER as u64))?;
        Ok(Self { file, xts, id, real, pos: 0, buf: Vec::new(), at: 0 })
    }
}

impl Read for EncReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.buf.len() {
            let left = align_up(self.real).unwrap_or(self.real).saturating_sub(self.pos);
            if left == 0 || out.is_empty() {
                return Ok(0);
            }
            let n = usize::try_from(left.min(WRITE_CHUNK as u64)).unwrap_or(WRITE_CHUNK);
            self.buf.resize(n, 0);
            self.file.read_exact(&mut self.buf)?;
            self.xts.apply(false, self.id, self.pos, &mut self.buf)?;
            // El relleno del último bloque no es del archivo.
            let real_left = usize::try_from(self.real.saturating_sub(self.pos)).unwrap_or(usize::MAX);
            self.pos = self.pos.saturating_add(n as u64);
            self.buf.truncate(real_left.min(n));
            self.at = 0;
            if self.buf.is_empty() {
                return Ok(0);
            }
        }
        let avail = self.buf.get(self.at..).unwrap_or(&[]);
        let n = avail.len().min(out.len());
        if let (Some(dst), Some(src)) = (out.get_mut(..n), avail.get(..n)) {
            dst.copy_from_slice(src);
        }
        self.at = self.at.saturating_add(n);
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// IEEE 1619 / P1619, vector 10 (XTS-AES-256, unidad 0xff, 512 bytes): comprobado contra la
    /// implementación de la biblioteca `cryptography` de Python.
    #[test]
    fn ieee_1619_vector_10() {
        let k1: [u8; 32] =
            unhex("2718281828459045235360287471352662497757247093699959574966967627").try_into().unwrap();
        let k2: [u8; 32] =
            unhex("3141592653589793238462643383279502884197169399375105820974944592").try_into().unwrap();
        let x = Xts::from_keys(&k1, &k2);
        let plain: Vec<u8> = (0..512).map(|i| (i % 256) as u8).collect();
        let mut buf = plain.clone();
        x.apply(true, 0, 0xff * UNIT, &mut buf).unwrap();
        assert_eq!(buf, unhex(VECTOR_10_CT));
        x.apply(false, 0, 0xff * UNIT, &mut buf).unwrap();
        assert_eq!(buf, plain);
    }

    const VECTOR_10_CT: &str = include_str!("../tests/data/xts_vector10.hex");

    #[test]
    fn partial_blocks_match_whole_unit() {
        let key = StoreKey::from_bytes([7; 32]);
        let x = Xts::derived(&key, "files");
        let plain: Vec<u8> = (0..3 * UNIT as usize).map(|i| (i * 31 % 251) as u8).collect();
        let mut whole = plain.clone();
        x.apply(true, 9, 0, &mut whole).unwrap();
        // Por trozos desalineados con la unidad (pero alineados a 16): mismo resultado.
        let mut parts = plain.clone();
        let mut at = 0usize;
        for step in [320usize, 4096, 16, 3000 - 3000 % 16, 5000] {
            let end = (at + step).min(parts.len());
            x.apply(true, 9, at as u64, &mut parts[at..end]).unwrap();
            at = end;
        }
        x.apply(true, 9, at as u64, &mut parts[at..]).unwrap();
        assert_eq!(parts, whole);
        // Otro archivo, otro texto cifrado.
        let mut other = plain.clone();
        x.apply(true, 10, 0, &mut other).unwrap();
        assert_ne!(other, whole);
        assert!(x.apply(true, 9, 8, &mut [0u8; 16]).is_err());
    }

    #[test]
    fn file_format_roundtrip_and_streaming() {
        let x = Arc::new(Xts::derived(&StoreKey::from_bytes([1; 32]), "files"));
        for n in [0usize, 1, 15, 16, 17, 4095, 4096, 70_000, 200_001] {
            let data: Vec<u8> = (0..n).map(|i| (i % 253) as u8).collect();
            let enc = encrypt_bytes(&x, &data).unwrap();
            assert_eq!(enc.len() as u64, (FILE_HEADER + FILE_TRAILER) as u64 + align_up(n as u64).unwrap());
            if n >= 64 {
                assert!(!enc.windows(32).any(|w| data.windows(32).next() == Some(w)), "texto visible");
            }
            assert_eq!(decrypt_file(&x, enc.clone()).unwrap(), data, "n = {n}");
            let dir = tempfile::tempdir().unwrap();
            let p = dir.path().join("f");
            std::fs::write(&p, &enc).unwrap();
            let mut r = EncReader::open(&p, Arc::clone(&x)).unwrap();
            let mut back = Vec::new();
            r.read_to_end(&mut back).unwrap();
            assert_eq!(back, data);
        }
    }

    #[test]
    fn damaged_files_are_errors_not_panics() {
        let x = Arc::new(Xts::derived(&StoreKey::from_bytes([1; 32]), "files"));
        let enc = encrypt_bytes(&x, b"hola mundo").unwrap();
        for cut in 0..enc.len() {
            assert!(decrypt_file(&x, enc[..cut].to_vec()).is_err());
        }
        let mut bad = enc.clone();
        bad[0] = b'X';
        assert!(decrypt_file(&x, bad).is_err());
    }

    #[test]
    fn key_hex_and_marker() {
        let k = StoreKey::generate().unwrap();
        assert_eq!(StoreKey::from_hex(&k.to_hex()), Some(k.clone()));
        assert!(StoreKey::from_hex("abc").is_none());
        assert!(StoreKey::from_hex(&"zz".repeat(32)).is_none());
        assert_eq!(format!("{k:?}"), "StoreKey(…)");
        let dir = tempfile::tempdir().unwrap();
        write_marker(dir.path(), &k).unwrap();
        assert!(is_encrypted(dir.path()));
        verify_marker(dir.path(), &k).unwrap();
        let other = StoreKey::generate().unwrap();
        assert!(matches!(verify_marker(dir.path(), &other), Err(StoreError::WrongKey)));
    }

    proptest::proptest! {
        #[test]
        fn frames_never_panic(bytes in proptest::collection::vec(proptest::num::u8::ANY, 0..200)) {
            let x = Xts::derived(&StoreKey::from_bytes([3; 32]), "files");
            let _ = decrypt_file(&x, bytes);
        }
    }
}
