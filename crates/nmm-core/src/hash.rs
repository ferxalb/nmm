//! 32-byte BLAKE3 identifiers.
//!
//! All content identifiers are *keyed* BLAKE3 with a per-tenant secret key, so the same bytes
//! stored by two tenants produce unrelated identifiers (no cross-tenant dedup side channel).
//! Distinct derived keys are used for chunk IDs and object roots (domain separation).

use std::fmt;
use std::hash::{BuildHasherDefault, Hasher};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Hash32(pub [u8; 32]);

impl Hash32 {
    pub fn to_hex(&self) -> String {
        let mut s = String::with_capacity(64);
        for b in self.0 {
            s.push(char::from_digit((b >> 4) as u32, 16).unwrap());
            s.push(char::from_digit((b & 15) as u32, 16).unwrap());
        }
        s
    }
    pub fn from_hex(s: &str) -> Option<Self> {
        if s.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        let b = s.as_bytes();
        for i in 0..32 {
            let hi = (b[2 * i] as char).to_digit(16)?;
            let lo = (b[2 * i + 1] as char).to_digit(16)?;
            out[i] = (hi * 16 + lo) as u8;
        }
        Some(Hash32(out))
    }
    pub fn short(&self) -> String {
        self.to_hex()[..16].to_string()
    }
}

impl fmt::Debug for Hash32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.short())
    }
}
impl fmt::Display for Hash32 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

/// Tenant key material with domain-separated subkeys.
#[derive(Clone)]
pub struct Keys {
    chunk: [u8; 32],
    object: [u8; 32],
}

impl Keys {
    pub fn from_tenant_key(tenant: &[u8; 32]) -> Self {
        Keys {
            chunk: *blake3::keyed_hash(tenant, b"nmm/v1/chunk-id").as_bytes(),
            object: *blake3::keyed_hash(tenant, b"nmm/v1/object-root").as_bytes(),
        }
    }
    #[inline]
    pub fn chunk_id(&self, data: &[u8]) -> Hash32 {
        Hash32(*blake3::keyed_hash(&self.chunk, data).as_bytes())
    }
    pub fn object_hasher(&self) -> ObjectRootHasher {
        ObjectRootHasher { h: blake3::Hasher::new_keyed(&self.object), size: 0, n: 0 }
    }
}

/// Object root = keyed BLAKE3 over the ordered `(chunk_id, len)` list and total size.
/// Computing it costs ~36 bytes of hashing per chunk instead of a second pass over the content,
/// yet it commits to every byte because each chunk id commits to its chunk.
pub struct ObjectRootHasher {
    h: blake3::Hasher,
    size: u64,
    n: u64,
}
impl ObjectRootHasher {
    #[inline]
    pub fn push(&mut self, id: &Hash32, len: u32) {
        self.h.update(&id.0);
        self.h.update(&len.to_le_bytes());
        self.size += len as u64;
        self.n += 1;
    }
    pub fn finish(mut self) -> Hash32 {
        self.h.update(&self.size.to_le_bytes());
        self.h.update(&self.n.to_le_bytes());
        Hash32(*self.h.finalize().as_bytes())
    }
}

/// Hasher for maps keyed by [`Hash32`]: the key is already uniformly distributed, so take 8 bytes.
#[derive(Default)]
pub struct IdHasher(u64);
impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        // Hash32's derived Hash writes the [u8;32] array in one call; take 8 bytes directly.
        let v = if bytes.len() >= 8 {
            u64::from_le_bytes(bytes[bytes.len() - 8..].try_into().unwrap())
        } else {
            let mut v = 0u64;
            for (i, b) in bytes.iter().rev().enumerate() {
                v |= (*b as u64) << (8 * i);
            }
            v
        };
        self.0 ^= v;
    }
    fn write_usize(&mut self, _: usize) {}
}
pub type IdBuild = BuildHasherDefault<IdHasher>;
pub type IdMap<V> = std::collections::HashMap<Hash32, V, IdBuild>;
pub type IdSet = std::collections::HashSet<Hash32, IdBuild>;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hex_roundtrip() {
        let h = Hash32([7u8; 32]);
        assert_eq!(Hash32::from_hex(&h.to_hex()), Some(h));
        assert_eq!(Hash32::from_hex("zz"), None);
    }
    #[test]
    fn tenant_keys_separate_ids() {
        let a = Keys::from_tenant_key(&[1; 32]);
        let b = Keys::from_tenant_key(&[2; 32]);
        assert_ne!(a.chunk_id(b"hello"), b.chunk_id(b"hello"));
        assert_eq!(a.chunk_id(b"hello"), a.chunk_id(b"hello"));
    }
}
