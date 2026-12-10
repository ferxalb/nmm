//! Durable blob storage.
//!
//! The engine needs only five primitives, chosen so they map 1:1 onto S3-compatible object storage
//! (R2, S3, MinIO) as well as onto a POSIX filesystem:
//!
//! | primitive            | local filesystem                                  | S3 / R2                      |
//! |----------------------|---------------------------------------------------|------------------------------|
//! | `put_file`           | fsync(file) → rename → fsync(dir)                 | PutObject / multipart        |
//! | `create_if_absent`   | write tmp → fsync → link(tmp, key) (EEXIST=false) → fsync(dir) | PutObject `If-None-Match: *` |
//! | `read_at`            | pread                                             | GET with `Range`             |
//! | `get` / `size`       | read / metadata                                   | GET / HEAD                   |
//! | `list`               | readdir                                           | ListObjectsV2                |
//!
//! `create_if_absent` is the only primitive that needs to be atomic and exclusive; it is the
//! commit point (manifest publication) and the single-writer fence.

use crate::{Error, Result};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

pub trait Backend: Send + Sync {
    fn describe(&self) -> String;
    /// Durably store an already-fsynced staged file under `key`. Keys passed here are
    /// content-addressed, so overwriting an existing key with identical bytes is harmless.
    fn put_file(&self, key: &str, staged: &Path) -> Result<()>;
    /// Atomically and durably create `key` iff it does not exist. Returns `Ok(false)` if it exists.
    fn create_if_absent(&self, key: &str, data: &[u8]) -> Result<bool>;
    fn get(&self, key: &str) -> Result<Vec<u8>>;
    fn read_at(&self, key: &str, off: u64, buf: &mut [u8]) -> Result<()>;
    fn size(&self, key: &str) -> Result<u64>;
    /// Keys directly under a directory-like prefix such as `"manifest/"`, sorted.
    fn list(&self, prefix: &str) -> Result<Vec<String>>;
    fn delete(&self, key: &str) -> Result<()>;
    /// Last-modified time (ms since epoch) of an object, if the backend can tell. GC treats `None`
    /// as "unknown age" and never deletes such objects.
    fn modified_ms(&self, _key: &str) -> Result<Option<u64>> {
        Ok(None)
    }
    /// Local directory for staging files before `put_file` (same filesystem when local).
    fn staging_dir(&self) -> PathBuf;
    /// Counters for observability/benchmarks.
    fn io_stats(&self) -> IoStats {
        IoStats::default()
    }
}

#[derive(Default, Debug, Clone, Copy, serde::Serialize)]
pub struct IoStats {
    pub read_ops: u64,
    pub read_bytes: u64,
    pub write_ops: u64,
    pub write_bytes: u64,
}

#[derive(Default)]
struct Counters {
    read_ops: AtomicU64,
    read_bytes: AtomicU64,
    write_ops: AtomicU64,
    write_bytes: AtomicU64,
}

pub struct LocalBackend {
    root: PathBuf,
    handles: RwLock<HashMap<String, Arc<File>>>,
    c: Counters,
}

fn fsync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = dir; // Windows: directory entries are durable once MoveFileEx returns with WRITE_THROUGH semantics; revisit.
    }
    Ok(())
}

impl LocalBackend {
    pub fn open(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        for d in ["seg", "manifest", "ckpt", "gc", "tmp"] {
            fs::create_dir_all(root.join(d))?;
        }
        Ok(LocalBackend { root, handles: RwLock::new(HashMap::new()), c: Counters::default() })
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    fn path(&self, key: &str) -> Result<PathBuf> {
        if key.split('/').any(|s| s.is_empty() || s == ".." || s == ".") || key.starts_with('/') {
            return Err(Error::invalid(format!("bad backend key {key:?}")));
        }
        Ok(self.root.join(key))
    }
    fn handle(&self, key: &str) -> Result<Arc<File>> {
        if let Some(f) = self.handles.read().unwrap().get(key) {
            return Ok(f.clone());
        }
        let f = Arc::new(File::open(self.path(key)?).map_err(|e| map_nf(e, key))?);
        let mut h = self.handles.write().unwrap();
        if h.len() > 4096 {
            h.clear(); // crude bound on open descriptors
        }
        h.insert(key.to_string(), f.clone());
        Ok(f)
    }
}

fn map_nf(e: std::io::Error, key: &str) -> Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        Error::NotFound(key.to_string())
    } else {
        Error::Io(e)
    }
}

impl Backend for LocalBackend {
    fn describe(&self) -> String {
        format!("local:{}", self.root.display())
    }
    fn put_file(&self, key: &str, staged: &Path) -> Result<()> {
        let dst = self.path(key)?;
        let len = fs::metadata(staged)?.len();
        fs::rename(staged, &dst)?;
        fsync_dir(dst.parent().unwrap())?;
        self.c.write_ops.fetch_add(1, Ordering::Relaxed);
        self.c.write_bytes.fetch_add(len, Ordering::Relaxed);
        Ok(())
    }
    fn create_if_absent(&self, key: &str, data: &[u8]) -> Result<bool> {
        let dst = self.path(key)?;
        let tmp = self.staging_dir().join(format!("cia-{}-{}", std::process::id(), rand::random::<u64>()));
        {
            let mut f = File::options().write(true).create_new(true).open(&tmp)?;
            f.write_all(data)?;
            f.sync_all()?;
        }
        fsync_dir(&self.staging_dir())?;
        let r = fs::hard_link(&tmp, &dst);
        let _ = fs::remove_file(&tmp);
        match r {
            Ok(()) => {
                fsync_dir(dst.parent().unwrap())?;
                self.c.write_ops.fetch_add(1, Ordering::Relaxed);
                self.c.write_bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        let b = fs::read(self.path(key)?).map_err(|e| map_nf(e, key))?;
        self.c.read_ops.fetch_add(1, Ordering::Relaxed);
        self.c.read_bytes.fetch_add(b.len() as u64, Ordering::Relaxed);
        Ok(b)
    }
    fn read_at(&self, key: &str, off: u64, buf: &mut [u8]) -> Result<()> {
        let f = self.handle(key)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::FileExt;
            f.read_exact_at(buf, off).map_err(|e| {
                if e.kind() == std::io::ErrorKind::UnexpectedEof { Error::corrupt(format!("{key}: short read at {off}")) } else { Error::Io(e) }
            })?;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileExt;
            let mut done = 0;
            while done < buf.len() {
                let n = f.seek_read(&mut buf[done..], off + done as u64)?;
                if n == 0 { return Err(Error::corrupt(format!("{key}: short read"))); }
                done += n;
            }
        }
        self.c.read_ops.fetch_add(1, Ordering::Relaxed);
        self.c.read_bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);
        Ok(())
    }
    fn size(&self, key: &str) -> Result<u64> {
        Ok(fs::metadata(self.path(key)?).map_err(|e| map_nf(e, key))?.len())
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let dir = self.root.join(prefix.trim_end_matches('/'));
        let mut out = Vec::new();
        match fs::read_dir(&dir) {
            Ok(rd) => {
                for e in rd {
                    let e = e?;
                    if e.file_type()?.is_file() {
                        if let Some(n) = e.file_name().to_str() {
                            out.push(format!("{}/{}", prefix.trim_end_matches('/'), n));
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        out.sort();
        Ok(out)
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.handles.write().unwrap().remove(key);
        match fs::remove_file(self.path(key)?) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
    fn staging_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }
    fn modified_ms(&self, key: &str) -> Result<Option<u64>> {
        let m = fs::metadata(self.path(key)?).map_err(|e| map_nf(e, key))?.modified()?;
        Ok(m.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as u64))
    }
    fn io_stats(&self) -> IoStats {
        IoStats {
            read_ops: self.c.read_ops.load(Ordering::Relaxed),
            read_bytes: self.c.read_bytes.load(Ordering::Relaxed),
            write_ops: self.c.write_ops.load(Ordering::Relaxed),
            write_bytes: self.c.write_bytes.load(Ordering::Relaxed),
        }
    }
}

/// Fault-injecting wrapper used by crash/recovery tests: fails the N-th mutating operation
/// (sliding N across every I/O of an operation, SQLite-style), or simulates ENOSPC once a byte
/// budget is exhausted.
pub struct FaultBackend<B: Backend> {
    pub inner: B,
    /// Remaining successful mutating ops before failure; negative = never fail.
    pub fail_after_ops: AtomicI64,
    /// Remaining writable bytes; negative = unlimited.
    pub space_left: AtomicI64,
}

impl<B: Backend> FaultBackend<B> {
    pub fn new(inner: B) -> Self {
        FaultBackend { inner, fail_after_ops: AtomicI64::new(-1), space_left: AtomicI64::new(-1) }
    }
    fn tick(&self, bytes: u64) -> Result<()> {
        let n = self.fail_after_ops.load(Ordering::SeqCst);
        if n == 0 {
            return Err(Error::Fault("injected I/O failure".into()));
        }
        if n > 0 {
            self.fail_after_ops.fetch_sub(1, Ordering::SeqCst);
        }
        let s = self.space_left.load(Ordering::SeqCst);
        if s >= 0 {
            if (bytes as i64) > s {
                return Err(Error::Io(std::io::Error::other("ENOSPC (simulated): no space left on device")));
            }
            self.space_left.fetch_sub(bytes as i64, Ordering::SeqCst);
        }
        Ok(())
    }
}

impl<B: Backend> Backend for FaultBackend<B> {
    fn describe(&self) -> String {
        format!("fault({})", self.inner.describe())
    }
    fn put_file(&self, key: &str, staged: &Path) -> Result<()> {
        self.tick(fs::metadata(staged)?.len())?;
        self.inner.put_file(key, staged)
    }
    fn create_if_absent(&self, key: &str, data: &[u8]) -> Result<bool> {
        self.tick(data.len() as u64)?;
        self.inner.create_if_absent(key, data)
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        self.inner.get(key)
    }
    fn read_at(&self, key: &str, off: u64, buf: &mut [u8]) -> Result<()> {
        self.inner.read_at(key, off, buf)
    }
    fn size(&self, key: &str) -> Result<u64> {
        self.inner.size(key)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        self.inner.list(prefix)
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.inner.delete(key)
    }
    fn staging_dir(&self) -> PathBuf {
        self.inner.staging_dir()
    }
    fn modified_ms(&self, key: &str) -> Result<Option<u64>> {
        self.inner.modified_ms(key)
    }
    fn io_stats(&self) -> IoStats {
        self.inner.io_stats()
    }
}

impl<T: Backend + ?Sized> Backend for Arc<T> {
    fn describe(&self) -> String { (**self).describe() }
    fn put_file(&self, key: &str, staged: &Path) -> Result<()> { (**self).put_file(key, staged) }
    fn create_if_absent(&self, key: &str, data: &[u8]) -> Result<bool> { (**self).create_if_absent(key, data) }
    fn get(&self, key: &str) -> Result<Vec<u8>> { (**self).get(key) }
    fn read_at(&self, key: &str, off: u64, buf: &mut [u8]) -> Result<()> { (**self).read_at(key, off, buf) }
    fn size(&self, key: &str) -> Result<u64> { (**self).size(key) }
    fn list(&self, prefix: &str) -> Result<Vec<String>> { (**self).list(prefix) }
    fn delete(&self, key: &str) -> Result<()> { (**self).delete(key) }
    fn staging_dir(&self) -> PathBuf { (**self).staging_dir() }
    fn modified_ms(&self, key: &str) -> Result<Option<u64>> { (**self).modified_ms(key) }
    fn io_stats(&self) -> IoStats { (**self).io_stats() }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn create_if_absent_is_exclusive() {
        let d = tempfile::tempdir().unwrap();
        let b = LocalBackend::open(d.path()).unwrap();
        assert!(b.create_if_absent("manifest/1", b"a").unwrap());
        assert!(!b.create_if_absent("manifest/1", b"b").unwrap());
        assert_eq!(b.get("manifest/1").unwrap(), b"a");
        assert!(b.path("../x").is_err());
        assert!(b.list("tmp/").unwrap().is_empty(), "no leftover temp files");
    }
}
