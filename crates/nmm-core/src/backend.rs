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
    /// Make an existing key durable (Phase 1.5, R-5): used when reconciling a publication whose
    /// response was an error but whose object exists. Local: fsync the file and its directory.
    /// Object stores acknowledge a PUT only once it is durable, so the default is a no-op.
    /// Wrappers must forward this.
    fn sync_key(&self, _key: &str) -> Result<()> {
        Ok(())
    }
    /// Whether a `create_if_absent` that returned (with any result) can no longer take effect
    /// later (Phase 1.5, R-5). True for the local filesystem: its system calls have completed.
    /// False for object stores: a request whose response was lost may still be in flight, so
    /// a negative read after it proves nothing (Cloudflare R2 consistency model). Conservative
    /// default: false. Wrappers must forward this.
    fn create_settles_on_return(&self) -> bool {
        false
    }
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
    max_handles: usize,
    c: Counters,
}

fn default_handle_cap() -> usize {
    #[cfg(unix)]
    {
        let mut rl = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY (U7): `rl` is a valid writable `libc::rlimit` struct for `getrlimit(RLIMIT_NOFILE)`.
        if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) } == 0 {
            let soft = usize::try_from(rl.rlim_cur).unwrap_or(usize::MAX);
            return (soft / 4).clamp(16, 1024);
        }
    }
    256
}

fn is_fd_exhausted(e: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        matches!(e.raw_os_error(), Some(libc::EMFILE) | Some(libc::ENFILE))
    }
    #[cfg(not(unix))]
    {
        let _ = e;
        false
    }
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
        Self::open_with_handle_cap(root, default_handle_cap())
    }
    pub fn open_with_handle_cap(root: impl Into<PathBuf>, max_handles: usize) -> Result<Self> {
        let root = root.into();
        for d in ["seg", "manifest", "ckpt", "gc", "pin", "tmp"] {
            fs::create_dir_all(root.join(d))?;
        }
        Ok(LocalBackend {
            root,
            handles: RwLock::new(HashMap::new()),
            max_handles: max_handles.max(1),
            c: Counters::default(),
        })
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
        let path = self.path(key)?;
        let opened = match File::open(&path) {
            Ok(f) => f,
            Err(e) if is_fd_exhausted(&e) => {
                // Evict cached segment descriptors and retry once so handle caching never starves
                // reads on low-NOFILE hosts (e.g. macOS default ulimit -n = 256).
                self.handles.write().unwrap().clear();
                File::open(&path).map_err(|e| map_nf(e, key))?
            }
            Err(e) => return Err(map_nf(e, key)),
        };
        let f = Arc::new(opened);
        let mut h = self.handles.write().unwrap();
        if h.len() >= self.max_handles {
            let target = self.max_handles / 2;
            let mut to_drop = h.len().saturating_sub(target);
            h.retain(|_, _| {
                if to_drop > 0 {
                    to_drop -= 1;
                    false
                } else {
                    true
                }
            });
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
    fn sync_key(&self, key: &str) -> Result<()> {
        let p = self.path(key)?;
        File::open(&p).map_err(|e| map_nf(e, key))?.sync_all()?;
        fsync_dir(p.parent().unwrap())
    }
    fn create_settles_on_return(&self) -> bool {
        true
    }
    fn put_file(&self, key: &str, staged: &Path) -> Result<()> {
        let dst = self.path(key)?;
        let len = fs::metadata(staged)?.len();
        crate::fault::hit("backend.put_file.before_rename")?;
        fs::rename(staged, &dst)?;
        crate::fault::hit("backend.put_file.after_rename")?;
        fsync_dir(dst.parent().unwrap())?;
        self.c.write_ops.fetch_add(1, Ordering::Relaxed);
        self.c.write_bytes.fetch_add(len, Ordering::Relaxed);
        Ok(())
    }
    fn create_if_absent(&self, key: &str, data: &[u8]) -> Result<bool> {
        let dst = self.path(key)?;
        let tmp = self.staging_dir().join(format!("cia-{}-{}", std::process::id(), rand::random::<u64>()));
        // Phase 1.5: the temporary is removed on every path. Before, an error between its
        // creation and the link (ENOSPC while writing, a failed fsync) leaked it until the next
        // writer open, so a long-running server under disk pressure accumulated them.
        struct RemoveOnDrop<'a>(&'a Path);
        impl Drop for RemoveOnDrop<'_> {
            fn drop(&mut self) {
                let _ = fs::remove_file(self.0);
            }
        }
        let _tmp_guard = RemoveOnDrop(&tmp);
        {
            let mut f = File::options().write(true).create_new(true).open(&tmp)?;
            f.write_all(data)?;
            crate::fault::hit("backend.create_if_absent.before_sync")?;
            f.sync_all()?;
        }
        fsync_dir(&self.staging_dir())?;
        crate::fault::hit("backend.create_if_absent.before_link")?;
        let r = fs::hard_link(&tmp, &dst);
        match r {
            Ok(()) => {
                crate::fault::hit("backend.create_if_absent.after_link")?;
                // A failure here leaves the key published with an unproven directory entry. It
                // is reported as `Error::Sync`, which reconciliation never upgrades to success.
                crate::fault::hit("backend.create_if_absent.sync_dir").map_err(|e| Error::Sync(format!("{key}: {e}")))?;
                fsync_dir(dst.parent().unwrap()).map_err(|e| match e {
                    Error::Io(e) => Error::Sync(format!("{key}: {e}")),
                    e => e,
                })?;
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
    fn sync_key(&self, key: &str) -> Result<()> {
        self.inner.sync_key(key)
    }
    fn create_settles_on_return(&self) -> bool {
        self.inner.create_settles_on_return()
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
    fn sync_key(&self, key: &str) -> Result<()> { (**self).sync_key(key) }
    fn create_settles_on_return(&self) -> bool { (**self).create_settles_on_return() }
    fn get(&self, key: &str) -> Result<Vec<u8>> { (**self).get(key) }
    fn read_at(&self, key: &str, off: u64, buf: &mut [u8]) -> Result<()> { (**self).read_at(key, off, buf) }
    fn size(&self, key: &str) -> Result<u64> { (**self).size(key) }
    fn list(&self, prefix: &str) -> Result<Vec<String>> { (**self).list(prefix) }
    fn delete(&self, key: &str) -> Result<()> { (**self).delete(key) }
    fn staging_dir(&self) -> PathBuf { (**self).staging_dir() }
    fn modified_ms(&self, key: &str) -> Result<Option<u64>> { (**self).modified_ms(key) }
    fn io_stats(&self) -> IoStats { (**self).io_stats() }
}

/// Deterministic simulated power-loss backend (inspired by CrashMonkey/ACE B3).
///
/// Models a volatile write buffer (`pending`) layered over a durable disk image (`durable`).
/// Every mutating call records an explicit op in `history` and flushes to `durable` at its
/// persistence barrier (`fsync(file)` + `fsync(dir)`). Tests can deterministically replay any
/// prefix of operations and inject:
/// - **drop_unsynced**: power cut before the barrier flushes the pending op;
/// - **torn_write**: partial-sector write leaving a truncated prefix of the new file on disk;
/// - **reordered**: a later unsynced op persists while an earlier unsynced op is lost.
///
/// Note: This is *simulated* storage power-loss modeling (distinct from SIGKILL process crashes
/// and physical hardware power cuts, which require dedicated power-switched hardware).
#[derive(Clone, Debug)]
pub enum PlOp {
    Put { key: String, data: Vec<u8> },
    CreateIfAbsent { key: String, data: Vec<u8>, won: bool },
    Delete { key: String },
}

pub struct PowerLossBackend {
    staging: PathBuf,
    durable: RwLock<HashMap<String, Vec<u8>>>,
    history: RwLock<Vec<PlOp>>,
    c: Counters,
}

impl PowerLossBackend {
    pub fn new(staging: impl Into<PathBuf>) -> Result<Self> {
        let staging = staging.into();
        fs::create_dir_all(&staging)?;
        Ok(PowerLossBackend {
            staging,
            durable: RwLock::new(HashMap::new()),
            history: RwLock::new(Vec::new()),
            c: Counters::default(),
        })
    }

    pub fn from_snapshot(staging: impl Into<PathBuf>, files: HashMap<String, Vec<u8>>) -> Result<Self> {
        let staging = staging.into();
        fs::create_dir_all(&staging)?;
        Ok(PowerLossBackend {
            staging,
            durable: RwLock::new(files),
            history: RwLock::new(Vec::new()),
            c: Counters::default(),
        })
    }

    pub fn history(&self) -> Vec<PlOp> {
        self.history.read().unwrap().clone()
    }

    pub fn snapshot(&self) -> HashMap<String, Vec<u8>> {
        self.durable.read().unwrap().clone()
    }

    /// Deterministically reconstruct the disk image after the first `n` ops, optionally injecting
    /// a torn (truncated) write of op `n` or a reordered op `n+1` (skipping op `n`).
    pub fn replay_crash_image(ops: &[PlOp], n: usize, torn_prefix: Option<usize>, reorder_skip_last: bool) -> HashMap<String, Vec<u8>> {
        let mut disk: HashMap<String, Vec<u8>> = HashMap::new();
        let limit = n.min(ops.len());
        for (i, op) in ops.iter().take(limit).enumerate() {
            if reorder_skip_last && limit >= 2 && i == limit - 2 {
                continue; // simulate op (limit-2) lost while op (limit-1) reached platter
            }
            match op {
                PlOp::Put { key, data } => { disk.insert(key.clone(), data.clone()); }
                PlOp::CreateIfAbsent { key, data, won: true } => { disk.entry(key.clone()).or_insert_with(|| data.clone()); }
                PlOp::CreateIfAbsent { won: false, .. } => {}
                PlOp::Delete { key } => { disk.remove(key); }
            }
        }
        if let (Some(plen), Some(op)) = (torn_prefix, ops.get(limit)) {
            match op {
                PlOp::Put { key, data } | PlOp::CreateIfAbsent { key, data, won: true } => {
                    disk.insert(key.clone(), data[..plen.min(data.len())].to_vec());
                }
                _ => {}
            }
        }
        disk
    }
}

impl Backend for PowerLossBackend {
    /// In-memory and synchronous: a create that returned has settled. `sync_key` keeps the
    /// default no-op, because this backend models `create_if_absent` as one durable step.
    fn create_settles_on_return(&self) -> bool {
        true
    }
    fn describe(&self) -> String {
        format!("powerloss:{}", self.staging.display())
    }
    fn put_file(&self, key: &str, staged: &Path) -> Result<()> {
        let data = fs::read(staged)?;
        let _ = fs::remove_file(staged);
        self.c.write_ops.fetch_add(1, Ordering::Relaxed);
        self.c.write_bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        self.durable.write().unwrap().insert(key.to_string(), data.clone());
        self.history.write().unwrap().push(PlOp::Put { key: key.to_string(), data });
        Ok(())
    }
    fn create_if_absent(&self, key: &str, data: &[u8]) -> Result<bool> {
        let mut d = self.durable.write().unwrap();
        if d.contains_key(key) {
            self.history.write().unwrap().push(PlOp::CreateIfAbsent { key: key.to_string(), data: data.to_vec(), won: false });
            return Ok(false);
        }
        d.insert(key.to_string(), data.to_vec());
        drop(d);
        self.c.write_ops.fetch_add(1, Ordering::Relaxed);
        self.c.write_bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        self.history.write().unwrap().push(PlOp::CreateIfAbsent { key: key.to_string(), data: data.to_vec(), won: true });
        Ok(true)
    }
    fn get(&self, key: &str) -> Result<Vec<u8>> {
        let d = self.durable.read().unwrap();
        let v = d.get(key).ok_or_else(|| Error::NotFound(key.to_string()))?;
        self.c.read_ops.fetch_add(1, Ordering::Relaxed);
        self.c.read_bytes.fetch_add(v.len() as u64, Ordering::Relaxed);
        Ok(v.clone())
    }
    fn read_at(&self, key: &str, off: u64, buf: &mut [u8]) -> Result<()> {
        let d = self.durable.read().unwrap();
        let v = d.get(key).ok_or_else(|| Error::NotFound(key.to_string()))?;
        let end = off.checked_add(buf.len() as u64).ok_or_else(|| Error::corrupt("offset overflow"))?;
        if end > v.len() as u64 {
            return Err(Error::corrupt(format!("{key}: short read at {off}")));
        }
        buf.copy_from_slice(&v[off as usize..end as usize]);
        self.c.read_ops.fetch_add(1, Ordering::Relaxed);
        self.c.read_bytes.fetch_add(buf.len() as u64, Ordering::Relaxed);
        Ok(())
    }
    fn size(&self, key: &str) -> Result<u64> {
        let d = self.durable.read().unwrap();
        Ok(d.get(key).ok_or_else(|| Error::NotFound(key.to_string()))?.len() as u64)
    }
    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let p = if prefix.is_empty() || prefix.ends_with('/') { prefix.to_string() } else { format!("{prefix}/") };
        let d = self.durable.read().unwrap();
        let mut out: Vec<String> = d.keys().filter(|k| k.starts_with(&p) && !k[p.len()..].contains('/')).cloned().collect();
        out.sort();
        Ok(out)
    }
    fn delete(&self, key: &str) -> Result<()> {
        self.durable.write().unwrap().remove(key);
        self.history.write().unwrap().push(PlOp::Delete { key: key.to_string() });
        Ok(())
    }
    fn modified_ms(&self, key: &str) -> Result<Option<u64>> {
        if self.durable.read().unwrap().contains_key(key) {
            Ok(Some(0)) // treat as old for GC tests
        } else {
            Err(Error::NotFound(key.to_string()))
        }
    }
    fn staging_dir(&self) -> PathBuf {
        self.staging.clone()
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

    #[test]
    fn handle_cache_respects_cap_across_many_segments() {
        let d = tempfile::tempdir().unwrap();
        let b = LocalBackend::open_with_handle_cap(d.path(), 8).unwrap();
        for i in 0..64u32 {
            let staged = b.staging_dir().join(format!("s{i}.tmp"));
            let payload = format!("segment-payload-{i:04}-padding-bytes");
            fs::write(&staged, payload.as_bytes()).unwrap();
            b.put_file(&format!("seg/{i:04}.nseg"), &staged).unwrap();
        }
        let mut buf = [0u8; 16];
        for i in 0..64u32 {
            b.read_at(&format!("seg/{i:04}.nseg"), 0, &mut buf).unwrap();
            assert_eq!(&buf, &format!("segment-payload-").as_bytes()[..16]);
            assert!(
                b.handles.read().unwrap().len() <= 8,
                "cached handles exceeded cap 8: {}",
                b.handles.read().unwrap().len()
            );
        }
    }
}
