//! Validation of namespace names and object keys.
//!
//! Keys are opaque object names, not filesystem paths, but they are materialised as paths by
//! `nmm get --out-dir`, so we reject anything that could escape a directory or confuse tooling.

use crate::{Error, Result};

pub const MAX_KEY: usize = 1024;

pub fn validate_ns(ns: &str) -> Result<()> {
    if ns.is_empty() || ns.len() > 128 {
        return Err(Error::invalid("namespace must be 1..=128 bytes"));
    }
    if !ns.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.') || ns.starts_with('.') {
        return Err(Error::invalid(format!("invalid namespace {ns:?}: use [A-Za-z0-9._-], not starting with '.'")));
    }
    Ok(())
}

pub fn validate_key(key: &str) -> Result<()> {
    if key.is_empty() || key.len() > MAX_KEY {
        return Err(Error::invalid("key must be 1..=1024 bytes"));
    }
    if key.starts_with('/') || key.contains('\\') || key.contains('\0') || key.chars().any(|c| c.is_control()) {
        return Err(Error::invalid(format!("invalid key {key:?}")));
    }
    for seg in key.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(Error::invalid(format!("invalid key segment in {key:?}")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_traversal() {
        for k in ["../x", "a/../b", "/etc/passwd", "a//b", "a\\b", "a/./b", "", "x\0y"] {
            assert!(validate_key(k).is_err(), "{k}");
        }
        for k in ["a", "src/main.rs", "dir/.hidden", "a..b"] {
            validate_key(k).unwrap();
        }
        assert!(validate_ns("../x").is_err());
        validate_ns("agent-1.mem").unwrap();
    }
}
