//! A Tantivy `Directory` that counts the bytes Tantivy writes (Phase 1.6, Workstream A).
//!
//! It delegates every operation to `MmapDirectory` unchanged and only counts: bytes written
//! through `open_write` and `atomic_write`, attributed to Tantivy's merge threads (named
//! `merge_thread_N` by Tantivy 0.27's segment updater) or to everything else, and split by file
//! extension. Durability and visibility are Tantivy's own: the wrapper adds no buffering that
//! outlives a `flush`, and `terminate` is forwarded, so the fsync Tantivy issues still happens.

use nmm_core::iostat::{self, Cat};
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use tantivy::directory::error::{DeleteError, LockError, OpenReadError, OpenWriteError};
use tantivy::directory::{
    AntiCallToken, Directory, DirectoryLock, FileHandle, FileSlice, Lock, MmapDirectory,
    TerminatingWrite, WatchCallback, WatchHandle, WritePtr,
};

/// File kinds Tantivy writes, by extension.
pub const KINDS: [&str; 9] = [
    "idx",
    "pos",
    "term",
    "store",
    "fast",
    "fieldnorm",
    "json",
    "del",
    "other",
];
static KIND_BYTES: [[AtomicU64; 9]; 2] = [const { [const { AtomicU64::new(0) }; 9] }; 2];

fn kind_of(path: &Path) -> usize {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    KINDS
        .iter()
        .position(|k| *k == ext)
        .unwrap_or(KINDS.len() - 1)
}

fn in_merge_thread() -> bool {
    std::thread::current()
        .name()
        .is_some_and(|n| n.starts_with("merge_thread"))
}

fn count(path: &Path, merge: bool, n: u64) {
    iostat::wrote(
        if merge {
            Cat::TantivyMerge
        } else {
            Cat::TantivyCommit
        },
        n,
        false,
    );
    KIND_BYTES[merge as usize][kind_of(path)].fetch_add(n, Relaxed);
}

/// `(origin, kind, bytes)` with origin `commit` or `merge`.
pub fn kind_stats() -> Vec<(&'static str, &'static str, u64)> {
    let mut v = Vec::new();
    for (o, name) in [(0usize, "commit"), (1, "merge")] {
        for (k, kind) in KINDS.iter().enumerate() {
            v.push((name, *kind, KIND_BYTES[o][k].load(Relaxed)));
        }
    }
    v
}

#[derive(Clone, Debug)]
pub(crate) struct CountingDir {
    inner: MmapDirectory,
}

impl CountingDir {
    pub(crate) fn open(path: &Path) -> tantivy::Result<CountingDir> {
        Ok(CountingDir {
            inner: MmapDirectory::open(path)?,
        })
    }
}

struct CountingWrite {
    inner: WritePtr,
    path: std::path::PathBuf,
    merge: bool,
}

impl Write for CountingWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.inner.write(buf)?;
        count(&self.path, self.merge, n as u64);
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl TerminatingWrite for CountingWrite {
    fn terminate_ref(&mut self, token: AntiCallToken) -> io::Result<()> {
        self.inner.terminate_ref(token)
    }
}

impl Directory for CountingDir {
    fn get_file_handle(&self, path: &Path) -> Result<Arc<dyn FileHandle>, OpenReadError> {
        self.inner.get_file_handle(path)
    }
    fn open_read(&self, path: &Path) -> Result<FileSlice, OpenReadError> {
        self.inner.open_read(path)
    }
    fn delete(&self, path: &Path) -> Result<(), DeleteError> {
        self.inner.delete(path)
    }
    fn exists(&self, path: &Path) -> Result<bool, OpenReadError> {
        self.inner.exists(path)
    }
    fn open_write(&self, path: &Path) -> Result<WritePtr, OpenWriteError> {
        let inner = self.inner.open_write(path)?;
        iostat::wrote(
            if in_merge_thread() {
                Cat::TantivyMerge
            } else {
                Cat::TantivyCommit
            },
            0,
            true,
        );
        let w = CountingWrite {
            inner,
            path: path.to_path_buf(),
            merge: in_merge_thread(),
        };
        Ok(BufWriter::with_capacity(0, Box::new(w)))
    }
    fn atomic_read(&self, path: &Path) -> Result<Vec<u8>, OpenReadError> {
        self.inner.atomic_read(path)
    }
    fn atomic_write(&self, path: &Path, data: &[u8]) -> io::Result<()> {
        self.inner.atomic_write(path, data)?;
        iostat::wrote(
            if in_merge_thread() {
                Cat::TantivyMerge
            } else {
                Cat::TantivyCommit
            },
            0,
            true,
        );
        count(path, in_merge_thread(), data.len() as u64);
        Ok(())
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
