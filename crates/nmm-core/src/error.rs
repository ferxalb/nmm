use std::io;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("corruption detected: {0}")]
    Corrupt(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid argument: {0}")]
    Invalid(String),
    #[error("write conflict: {0}")]
    Conflict(String),
    #[error("resource limit exceeded: {0}")]
    Limit(String),
    #[error("store already exists at {0}")]
    AlreadyExists(String),
    #[error("injected fault: {0}")]
    Fault(String),
    /// A durability barrier (fsync of a file or directory) failed. After such a failure the
    /// kernel may have dropped the dirty state, so a later successful fsync does not prove the
    /// earlier write durable ("fsyncgate"). Phase 1.5.
    #[error("durability barrier failed: {0}")]
    Sync(String),
    /// The operation is definitively **not** published, and never will be: nothing of it is
    /// visible to any reader. Retrying it as a new operation is safe. Phase 1.5 (R-5).
    #[error("operation aborted, nothing published: {0}")]
    Aborted(String),
    /// The outcome of the operation is unknown. It may or may not be published. The writer
    /// refuses further commits until it reconciles the outcome against authoritative state
    /// (`Store::reconcile`), except where noted in the message. Phase 1.5 (R-5).
    #[error("operation outcome indeterminate: {0}")]
    Indeterminate(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn corrupt(msg: impl Into<String>) -> Self {
        Error::Corrupt(msg.into())
    }
    pub fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }
}
