//! Directorio de tantivy cifrado (P.9): envuelve un `MmapDirectory` y guarda cada archivo en el
//! formato de [`crate::cipher`]. Las lecturas descifran solo los bloques pedidos (tantivy lee
//! trozos pequeños del diccionario y las listas de apariciones), sobre el *mmap* del texto cifrado.

use std::io::{self, BufWriter, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use tantivy::HasLen;
use tantivy::directory::error::{DeleteError, LockError, OpenReadError, OpenWriteError};
use tantivy::directory::{
    AntiCallToken, Directory, DirectoryLock, FileHandle, Lock, MmapDirectory, OwnedBytes, TerminatingWrite,
    WatchCallback, WatchHandle, WritePtr,
};

use crate::cipher::{EncWriter, FILE_HEADER, FILE_TRAILER, Xts, decrypt_file, encrypt_bytes, parse_frame};

const BLOCK: usize = 16;

/// Directorio de tantivy que cifra lo que escribe.
#[derive(Clone, Debug)]
pub(crate) struct EncDirectory {
    inner: MmapDirectory,
    xts: Arc<Xts>,
}

impl EncDirectory {
    pub(crate) fn open(dir: &Path, xts: Arc<Xts>) -> tantivy::Result<Self> {
        Ok(Self { inner: MmapDirectory::open(dir)?, xts })
    }
}

fn read_err(e: io::Error, path: &Path) -> OpenReadError {
    OpenReadError::wrap_io_error(e, path.to_path_buf())
}

/// Archivo cifrado abierto para leer.
#[derive(Debug)]
struct EncFile {
    inner: Arc<dyn FileHandle>,
    xts: Arc<Xts>,
    id: u64,
    len: usize,
}

impl HasLen for EncFile {
    fn len(&self) -> usize {
        self.len
    }
}

impl FileHandle for EncFile {
    fn read_bytes(&self, range: Range<usize>) -> io::Result<OwnedBytes> {
        if range.start > range.end || range.end > self.len {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "lectura fuera del archivo"));
        }
        if range.is_empty() {
            return Ok(OwnedBytes::empty());
        }
        let start = range.start & !(BLOCK - 1);
        let stop =
            range.end.checked_add(BLOCK - 1).map(|e| e & !(BLOCK - 1)).ok_or_else(|| io::Error::other("rango"))?;
        let cipher = self.inner.read_bytes(FILE_HEADER + start..FILE_HEADER + stop)?;
        let mut buf = cipher.as_slice().to_vec();
        self.xts.apply(false, self.id, start as u64, &mut buf)?;
        buf.truncate(range.end - start);
        buf.drain(..range.start - start);
        Ok(OwnedBytes::new(buf))
    }
}

/// Escritor de tantivy: cifra y, al terminar, escribe el epílogo y termina el de abajo.
struct EncTantivyWriter {
    w: EncWriter<WritePtr>,
}

impl Write for EncTantivyWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.w.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.w.flush()
    }
}

impl TerminatingWrite for EncTantivyWriter {
    fn terminate_ref(&mut self, token: AntiCallToken) -> io::Result<()> {
        self.w.finish()?;
        self.w.inner.terminate_ref(token)
    }
}

impl Directory for EncDirectory {
    fn get_file_handle(&self, path: &Path) -> Result<Arc<dyn FileHandle>, OpenReadError> {
        let inner = self.inner.get_file_handle(path)?;
        let total = inner.len();
        let header = inner.read_bytes(0..FILE_HEADER.min(total)).map_err(|e| read_err(e, path))?;
        let trailer = inner.read_bytes(total.saturating_sub(FILE_TRAILER)..total).map_err(|e| read_err(e, path))?;
        let (id, real) =
            parse_frame(header.as_slice(), trailer.as_slice(), total as u64).map_err(|e| read_err(e, path))?;
        let len = usize::try_from(real).map_err(|e| read_err(io::Error::other(e), path))?;
        Ok(Arc::new(EncFile { inner, xts: Arc::clone(&self.xts), id, len }))
    }

    fn delete(&self, path: &Path) -> Result<(), DeleteError> {
        self.inner.delete(path)
    }

    fn exists(&self, path: &Path) -> Result<bool, OpenReadError> {
        self.inner.exists(path)
    }

    fn open_write(&self, path: &Path) -> Result<WritePtr, OpenWriteError> {
        let inner = self.inner.open_write(path)?;
        let w = EncWriter::new(inner, Arc::clone(&self.xts))
            .map_err(|e| OpenWriteError::wrap_io_error(e, PathBuf::from(path)))?;
        Ok(BufWriter::new(Box::new(EncTantivyWriter { w })))
    }

    fn atomic_read(&self, path: &Path) -> Result<Vec<u8>, OpenReadError> {
        let bytes = self.inner.atomic_read(path)?;
        decrypt_file(&self.xts, bytes).map_err(|e| read_err(e, path))
    }

    fn atomic_write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        let enc = encrypt_bytes(&self.xts, data)?;
        self.inner.atomic_write(path, &enc)
    }

    fn sync_directory(&self) -> io::Result<()> {
        self.inner.sync_directory()
    }

    fn acquire_lock(&self, lock: &Lock) -> Result<DirectoryLock, LockError> {
        self.inner.acquire_lock(lock)
    }

    fn watch(&self, watch_callback: WatchCallback) -> tantivy::Result<WatchHandle> {
        self.inner.watch(watch_callback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cipher::StoreKey;

    #[test]
    fn write_then_read_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let xts = Arc::new(Xts::derived(&StoreKey::from_bytes([5; 32]), "files"));
        let d = EncDirectory::open(dir.path(), xts).unwrap();
        let data: Vec<u8> = (0..20_000u32).map(|i| (i % 241) as u8).collect();
        let mut w = d.open_write(Path::new("seg.idx")).unwrap();
        w.write_all(&data[..7]).unwrap();
        w.write_all(&data[7..]).unwrap();
        w.terminate().unwrap();
        let raw = std::fs::read(dir.path().join("seg.idx")).unwrap();
        assert!(!raw.windows(64).any(|x| x == &data[100..164]));
        let f = d.open_read(Path::new("seg.idx")).unwrap();
        assert_eq!(f.len(), data.len());
        for r in [0..0, 0..1, 3..19, 4090..4110, 15_999..20_000, 0..20_000] {
            assert_eq!(f.read_bytes_slice(r.clone()).unwrap().as_slice(), &data[r]);
        }
        d.atomic_write(Path::new("meta.json"), b"{\"x\":1}").unwrap();
        assert_eq!(d.atomic_read(Path::new("meta.json")).unwrap(), b"{\"x\":1}");
        assert!(!std::fs::read(dir.path().join("meta.json")).unwrap().windows(5).any(|w| w == b"\"x\":1"));
    }
}
