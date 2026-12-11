//! S3-compatible object backend (Cloudflare R2, AWS S3, MinIO) over HTTPS with SigV4.
//!
//! Semantics (see `Backend` docs):
//! * `put_file` — PutObject, or multipart above `multipart_threshold`. Segment keys are content
//!   addressed, so a retried or duplicated upload is harmless.
//! * `create_if_absent` — PutObject with `If-None-Match: *`. `412` ⇒ the key exists. Network errors
//!   and 5xx are *ambiguous* (the write may have landed): the request is retried, and a `412` that
//!   follows an ambiguous attempt is resolved by reading the object back and comparing bytes
//!   (manifests embed a unique writer id, so equality proves the earlier attempt was ours).
//! * Acknowledgement therefore means: the object is readable and byte-identical in the bucket.
//!
//! Everything is synchronous and bounded: at most `multipart_threshold` bytes are buffered per
//! upload, retries are capped, and no background threads are started.

use crate::backend::{Backend, IoStats};
use crate::{Error, Result};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Debug)]
pub struct S3Config {
    /// e.g. `https://<account>.r2.cloudflarestorage.com` (path-style addressing is used).
    pub endpoint: String,
    pub bucket: String,
    /// Key prefix inside the bucket, without leading/trailing slash. One store per prefix.
    pub prefix: String,
    pub region: String,
    pub access_key: String,
    pub secret_key: String,
    pub multipart_threshold: usize,
    pub part_size: usize,
    pub max_attempts: u32,
}

impl S3Config {
    pub fn new(endpoint: &str, bucket: &str, prefix: &str, access_key: &str, secret_key: &str) -> Self {
        S3Config {
            endpoint: endpoint.trim_end_matches('/').to_string(),
            bucket: bucket.into(),
            prefix: prefix.trim_matches('/').to_string(),
            region: "auto".into(),
            access_key: access_key.into(),
            secret_key: secret_key.into(),
            multipart_threshold: 64 << 20,
            part_size: 16 << 20,
            max_attempts: 4,
        }
    }
}

pub struct S3Backend {
    cfg: S3Config,
    agent: ureq::Agent,
    staging: PathBuf,
    rd_ops: AtomicU64,
    rd_bytes: AtomicU64,
    wr_ops: AtomicU64,
    wr_bytes: AtomicU64,
    /// Test hook: pretend the response of the next N conditional creates was lost after the server applied them.
    pub drop_response_for_next: AtomicU64,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn sha256_hex(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}
fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let mut m = <HmacSha256 as KeyInit>::new_from_slice(key).expect("hmac key");
    m.update(data.as_bytes());
    m.finalize().into_bytes().to_vec()
}
/// RFC 3986 percent-encoding as required by SigV4 (`/` kept when `keep_slash`).
fn enc(s: &str, keep_slash: bool) -> String {
    let mut o = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => o.push(b as char),
            b'/' if keep_slash => o.push('/'),
            _ => o.push_str(&format!("%{b:02X}")),
        }
    }
    o
}

/// Compute the SigV4 `Authorization` header value. `headers` must be lowercase-named, sorted, and
/// include `host` and `x-amz-date`. Exposed for the published AWS test vector.
pub fn sigv4_authorization(method: &str, canonical_uri: &str, canonical_query: &str, headers: &[(String, String)], payload_hash: &str,
    amz_date: &str, region: &str, service: &str, access_key: &str, secret_key: &str) -> String {
    let signed: Vec<&str> = headers.iter().map(|h| h.0.as_str()).collect();
    let canon_headers: String = headers.iter().map(|(k, v)| format!("{k}:{}\n", v.trim())).collect();
    let creq = format!("{method}\n{canonical_uri}\n{canonical_query}\n{canon_headers}\n{}\n{payload_hash}", signed.join(";"));
    let date = &amz_date[..8];
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let sts = format!("AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}", sha256_hex(creq.as_bytes()));
    let k = hmac(format!("AWS4{secret_key}").as_bytes(), date);
    let k = hmac(&k, region);
    let k = hmac(&k, service);
    let k = hmac(&k, "aws4_request");
    let sig = hex(&hmac(&k, &sts));
    format!("AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={}, Signature={sig}", signed.join(";"))
}

fn amz_now() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let (days, rem) = (t.div_euclid(86400), t.rem_euclid(86400));
    // civil-from-days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}{m:02}{d:02}T{:02}{:02}{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

struct Resp {
    status: u16,
    body: Vec<u8>,
    etag: Option<String>,
    len: Option<u64>,
    last_modified: Option<String>,
    write_id: Option<String>,
}

impl S3Backend {
    pub fn new(cfg: S3Config) -> Result<Self> {
        if cfg.bucket.is_empty() || cfg.access_key.is_empty() || cfg.secret_key.is_empty() {
            return Err(Error::invalid("s3 backend requires bucket and credentials"));
        }
        let staging = std::env::temp_dir().join(format!("nmm-s3-staging-{}", std::process::id()));
        std::fs::create_dir_all(&staging)?;
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .into();
        Ok(S3Backend { cfg, agent, staging, rd_ops: 0.into(), rd_bytes: 0.into(), wr_ops: 0.into(), wr_bytes: 0.into(), drop_response_for_next: 0.into() })
    }

    pub fn from_env(prefix: &str) -> Result<Self> {
        let g = |k: &str| std::env::var(k).map_err(|_| Error::invalid(format!("{k} is required")));
        let mut c = S3Config::new(&g("NMM_S3_ENDPOINT")?, &g("NMM_S3_BUCKET")?, prefix, &g("AWS_ACCESS_KEY_ID")?, &g("AWS_SECRET_ACCESS_KEY")?);
        if let Ok(r) = std::env::var("NMM_S3_REGION") {
            c.region = r;
        }
        Self::new(c)
    }

    fn obj_path(&self, key: &str) -> String {
        let k = if self.cfg.prefix.is_empty() { key.to_string() } else { format!("{}/{}", self.cfg.prefix, key) };
        format!("/{}/{}", self.cfg.bucket, k)
    }

    fn host(&self) -> String {
        self.cfg.endpoint.split("://").nth(1).unwrap_or(&self.cfg.endpoint).to_string()
    }

    /// One signed request, no retries.
    fn once(&self, method: &str, path: &str, query: &[(&str, String)], extra: &[(&str, String)], body: &[u8]) -> std::result::Result<Resp, String> {
        let mut q: Vec<(String, String)> = query.iter().map(|(k, v)| (enc(k, false), enc(v, false))).collect();
        q.sort();
        let cq = q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
        let amz = amz_now();
        let ph = sha256_hex(body);
        let mut hs: Vec<(String, String)> = vec![("host".into(), self.host()), ("x-amz-content-sha256".into(), ph.clone()), ("x-amz-date".into(), amz.clone())];
        for (k, v) in extra {
            hs.push((k.to_lowercase(), v.clone()));
        }
        hs.sort();
        let cu = enc(path, true);
        let auth = sigv4_authorization(method, &cu, &cq, &hs, &ph, &amz, &self.cfg.region, "s3", &self.cfg.access_key, &self.cfg.secret_key);
        let url = format!("{}{}{}", self.cfg.endpoint, cu, if cq.is_empty() { String::new() } else { format!("?{cq}") });
        let mut req = ureq::http::Request::builder().method(method).uri(&url);
        for (k, v) in &hs {
            if k != "host" {
                req = req.header(k.as_str(), v.as_str());
            }
        }
        req = req.header("authorization", auth);
        let req = req.body(body.to_vec()).map_err(|e| e.to_string())?;
        let mut resp = self.agent.run(req).map_err(|e| e.to_string())?;
        let status = resp.status().as_u16();
        let etag = resp.headers().get("etag").and_then(|v| v.to_str().ok()).map(|s| s.trim_matches('"').to_string());
        let len = resp.headers().get("content-length").and_then(|v| v.to_str().ok()).and_then(|s| s.parse().ok());
        let last_modified = resp.headers().get("last-modified").and_then(|v| v.to_str().ok()).map(|s| s.to_string());
        let write_id = resp.headers().get("x-amz-meta-write-id").and_then(|v| v.to_str().ok()).map(|s| s.to_string());
        let body = if method == "HEAD" { Vec::new() } else { resp.body_mut().with_config().limit(1 << 31).read_to_vec().map_err(|e| e.to_string())? };
        Ok(Resp { status, body, etag, len, last_modified, write_id })
    }

    /// Retry on transport errors and 5xx/429 with capped exponential backoff.
    fn call(&self, method: &str, path: &str, query: &[(&str, String)], extra: &[(&str, String)], body: &[u8]) -> Result<(Resp, bool)> {
        let mut ambiguous = false;
        let mut last = String::new();
        for attempt in 0..self.cfg.max_attempts {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(100 << attempt.min(5)));
            }
            match self.once(method, path, query, extra, body) {
                Ok(r) if r.status >= 500 || r.status == 429 => {
                    ambiguous = true;
                    last = format!("http {}", r.status);
                }
                Ok(r) => return Ok((r, ambiguous)),
                Err(e) => {
                    ambiguous = true;
                    last = e;
                }
            }
        }
        Err(Error::Io(std::io::Error::other(format!("s3 {method} {path}: {last} after {} attempts", self.cfg.max_attempts))))
    }

    fn account(&self, read: bool, n: usize) {
        let (o, b) = if read { (&self.rd_ops, &self.rd_bytes) } else { (&self.wr_ops, &self.wr_bytes) };
        o.fetch_add(1, Ordering::Relaxed);
        b.fetch_add(n as u64, Ordering::Relaxed);
    }

    fn http_err(&self, what: &str, r: &Resp) -> Error {
        Error::Io(std::io::Error::other(format!("s3 {what}: http {} {}", r.status, String::from_utf8_lossy(&r.body).chars().take(300).collect::<String>())))
    }

    fn multipart_file(&self, key: &str, staged: &Path, total_len: u64) -> Result<()> {
        use std::io::Read;
        let path = self.obj_path(key);
        let (r, _) = self.call("POST", &path, &[("uploads", String::new())], &[], &[])?;
        if r.status != 200 {
            return Err(self.http_err("CreateMultipartUpload", &r));
        }
        let xml = String::from_utf8_lossy(&r.body).to_string();
        let upload_id = between(&xml, "<UploadId>", "</UploadId>").ok_or_else(|| Error::corrupt("no UploadId"))?.to_string();
        let res: Result<Vec<String>> = (|| {
            let mut f = std::fs::File::open(staged)?;
            let mut buf = vec![0u8; self.cfg.part_size.max(1)];
            let mut etags = Vec::new();
            let mut part_no = 1usize;
            loop {
                let mut filled = 0usize;
                while filled < buf.len() {
                    let n = f.read(&mut buf[filled..])?;
                    if n == 0 {
                        break;
                    }
                    filled += n;
                }
                if filled == 0 {
                    break;
                }
                let (r, _) = self.call("PUT", &path, &[("partNumber", part_no.to_string()), ("uploadId", upload_id.clone())], &[], &buf[..filled])?;
                if r.status != 200 {
                    return Err(self.http_err("UploadPart", &r));
                }
                etags.push(r.etag.ok_or_else(|| Error::corrupt("UploadPart without ETag"))?);
                part_no += 1;
            }
            Ok(etags)
        })();
        match res {
            Ok(etags) => {
                let mut x = String::from("<CompleteMultipartUpload>");
                for (i, e) in etags.iter().enumerate() {
                    x.push_str(&format!("<Part><PartNumber>{}</PartNumber><ETag>\"{e}\"</ETag></Part>", i + 1));
                }
                x.push_str("</CompleteMultipartUpload>");
                let (r, ambiguous) = self.call("POST", &path, &[("uploadId", upload_id.clone())], &[], x.as_bytes())?;
                let body_s = String::from_utf8_lossy(&r.body);
                // R2/S3 spec: if a prior attempt timed out (ambiguous) and actually committed, a retry of
                // CompleteMultipartUpload returns 404 NoSuchUpload. Reconcile via HeadObject size check.
                if r.status == 404 && ambiguous && body_s.contains("NoSuchUpload") {
                    if let Ok(sz) = self.size(key) {
                        if sz == total_len {
                            return Ok(());
                        }
                    }
                }
                // S3 may return 200 with an <Error> body.
                if r.status != 200 || body_s.contains("<Error>") {
                    let _ = self.call("DELETE", &path, &[("uploadId", upload_id)], &[], &[]);
                    return Err(self.http_err("CompleteMultipartUpload", &r));
                }
                Ok(())
            }
            Err(e) => {
                let _ = self.call("DELETE", &path, &[("uploadId", upload_id)], &[], &[]);
                Err(e)
            }
        }
    }
}

/// Parse an RFC 7231 IMF-fixdate such as `Wed, 21 Oct 2015 07:28:00 GMT`.
fn parse_http_date_ms(s: &str) -> Option<u64> {
    let p: Vec<&str> = s.split_whitespace().collect();
    if p.len() != 6 { return None; }
    let day: i64 = p[1].parse().ok()?;
    let mon = ["Jan","Feb","Mar","Apr","May","Jun","Jul","Aug","Sep","Oct","Nov","Dec"].iter().position(|m| *m == p[2])? as i64 + 1;
    let y: i64 = p[3].parse().ok()?;
    let t: Vec<i64> = p[4].split(':').filter_map(|x| x.parse().ok()).collect();
    if t.len() != 3 { return None; }
    let (yy, mm) = if mon <= 2 { (y - 1, mon + 9) } else { (y, mon - 3) };
    let era = yy.div_euclid(400);
    let yoe = yy.rem_euclid(400);
    let doy = (153 * mm + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(((days * 86400 + t[0] * 3600 + t[1] * 60 + t[2]) * 1000) as u64)
}

fn between<'a>(s: &'a str, a: &str, b: &str) -> Option<&'a str> {
    let i = s.find(a)? + a.len();
    let j = s[i..].find(b)? + i;
    Some(&s[i..j])
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

impl S3Backend {
    /// After an ambiguous conditional PUT (lost response / retried 5xx), decide whether *this*
    /// attempt created `key`. Primary: HEAD and compare the `x-amz-meta-write-id` we sent (one
    /// small request, proves writer identity). Fallback for stores that do not echo user metadata:
    /// GET and compare the payload (sound for NMM because every conditional payload embeds a
    /// unique writer id and timestamp).
    fn reconcile_create(&self, key: &str, write_id: &str, data: &[u8]) -> Result<bool> {
        let (r, _) = self.call("HEAD", &self.obj_path(key), &[], &[], &[])?;
        match r.status {
            200 => {
                if let Some(w) = r.write_id.as_deref() {
                    return Ok(w == write_id);
                }
            }
            404 => return Err(Error::Io(std::io::Error::other(format!("s3 {key}: ambiguous write and object absent on read-back")))),
            _ => {}
        }
        match self.get(key) {
            Ok(cur) => Ok(cur == data),
            Err(Error::NotFound(_)) => Err(Error::Io(std::io::Error::other(format!("s3 {key}: ambiguous write and object absent on read-back")))),
            Err(e) => Err(e),
        }
    }
}

impl Backend for S3Backend {
    fn describe(&self) -> String {
        format!("s3:{}/{}/{}", self.cfg.endpoint, self.cfg.bucket, self.cfg.prefix)
    }

    fn put_file(&self, key: &str, staged: &Path) -> Result<()> {
        let len = std::fs::metadata(staged)?.len();
        let path = self.obj_path(key);
        if len > self.cfg.multipart_threshold as u64 {
            self.multipart_file(key, staged, len)?;
        } else {
            let data = std::fs::read(staged)?;
            let (r, _) = self.call("PUT", &path, &[], &[], &data)?;
            if r.status != 200 {
                return Err(self.http_err("PutObject", &r));
            }
        }
        self.account(false, len as usize);
        // Durable remotely only once it reads back with the right size.
        let sz = self.size(key)?;
        if sz != len {
            return Err(Error::corrupt(format!("{key}: uploaded {len} bytes, remote reports {sz}")));
        }
        let _ = std::fs::remove_file(staged);
        Ok(())
    }

    fn create_if_absent(&self, key: &str, data: &[u8]) -> Result<bool> {
        let path = self.obj_path(key);
        let write_id = format!("{}-{:016x}", std::process::id(), rand::random::<u64>());
        let headers = [("if-none-match", "*".into()), ("x-amz-meta-write-id", write_id.clone())];
        let (r, ambiguous) = self.call("PUT", &path, &[], &headers, data)?;
        let injected = self.drop_response_for_next.load(Ordering::Relaxed) > 0 && self.drop_response_for_next.fetch_sub(1, Ordering::Relaxed) > 0;
        match r.status {
            200 if !injected => {
                self.account(false, data.len());
                Ok(true)
            }
            409 => {
                let body_s = String::from_utf8_lossy(&r.body);
                // Cloudflare R2 returns 409 ObjectLockedByBucketPolicy when a bucket lock rule blocks the write;
                // that is NOT a precondition failure from a competing writer.
                if body_s.contains("ObjectLockedByBucketPolicy") {
                    return Err(self.http_err("PutObject If-None-Match (bucket lock)", &r));
                }
                // AWS S3 returns 409 ConditionalRequestConflict when two conditional writes race.
                if ambiguous {
                    return self.reconcile_create(key, &write_id, data);
                }
                Ok(false)
            }
            200 | 412 => {
                // 412 PreconditionFailed: key exists. If any attempt was ambiguous (or lost response was injected),
                // reconcile by reading back the object and comparing exact bytes (manifests embed unique writer_id).
                if ambiguous || injected {
                    return self.reconcile_create(key, &write_id, data);
                }
                Ok(false)
            }
            _ => Err(self.http_err("PutObject If-None-Match", &r)),
        }
    }

    fn get(&self, key: &str) -> Result<Vec<u8>> {
        let (r, _) = self.call("GET", &self.obj_path(key), &[], &[], &[])?;
        match r.status {
            200 => {
                self.account(true, r.body.len());
                Ok(r.body)
            }
            404 => Err(Error::NotFound(key.into())),
            _ => Err(self.http_err("GetObject", &r)),
        }
    }

    fn read_at(&self, key: &str, off: u64, buf: &mut [u8]) -> Result<()> {
        if buf.is_empty() {
            return Ok(());
        }
        let range = format!("bytes={}-{}", off, off + buf.len() as u64 - 1);
        let (r, _) = self.call("GET", &self.obj_path(key), &[], &[("range", range)], &[])?;
        match r.status {
            206 | 200 if r.body.len() == buf.len() => {
                buf.copy_from_slice(&r.body);
                self.account(true, buf.len());
                Ok(())
            }
            404 => Err(Error::NotFound(key.into())),
            206 | 200 => Err(Error::corrupt(format!("{key}: ranged read returned {} bytes, wanted {}", r.body.len(), buf.len()))),
            _ => Err(self.http_err("GetObject(range)", &r)),
        }
    }

    fn size(&self, key: &str) -> Result<u64> {
        let (r, _) = self.call("HEAD", &self.obj_path(key), &[], &[], &[])?;
        match r.status {
            200 => r.len.ok_or_else(|| Error::corrupt("HEAD without content-length")),
            404 => Err(Error::NotFound(key.into())),
            _ => Err(self.http_err("HeadObject", &r)),
        }
    }

    fn list(&self, prefix: &str) -> Result<Vec<String>> {
        let full = if self.cfg.prefix.is_empty() { prefix.to_string() } else { format!("{}/{}", self.cfg.prefix, prefix) };
        let strip = if self.cfg.prefix.is_empty() { 0 } else { self.cfg.prefix.len() + 1 };
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        loop {
            let mut q = vec![("list-type", "2".to_string()), ("prefix", full.clone()), ("delimiter", "/".to_string())];
            if let Some(t) = &token {
                q.push(("continuation-token", t.clone()));
            }
            let (r, _) = self.call("GET", &format!("/{}", self.cfg.bucket), &q, &[], &[])?;
            if r.status != 200 {
                return Err(self.http_err("ListObjectsV2", &r));
            }
            let xml = String::from_utf8_lossy(&r.body).to_string();
            let mut rest = xml.as_str();
            while let Some(i) = rest.find("<Key>") {
                let j = rest[i..].find("</Key>").ok_or_else(|| Error::corrupt("bad list xml"))? + i;
                let k = xml_unescape(&rest[i + 5..j]);
                out.push(k[strip..].to_string());
                rest = &rest[j..];
            }
            if between(&xml, "<IsTruncated>", "</IsTruncated>") == Some("true") {
                token = between(&xml, "<NextContinuationToken>", "</NextContinuationToken>").map(xml_unescape);
                if token.is_none() {
                    return Err(Error::corrupt("truncated list without continuation token"));
                }
            } else {
                break;
            }
        }
        out.sort();
        Ok(out)
    }

    fn delete(&self, key: &str) -> Result<()> {
        let (r, _) = self.call("DELETE", &self.obj_path(key), &[], &[], &[])?;
        if r.status == 204 || r.status == 200 || r.status == 404 {
            Ok(())
        } else {
            Err(self.http_err("DeleteObject", &r))
        }
    }

    fn modified_ms(&self, key: &str) -> Result<Option<u64>> {
        let (r, _) = self.call("HEAD", &self.obj_path(key), &[], &[], &[])?;
        match r.status {
            200 => Ok(r.last_modified.as_deref().and_then(parse_http_date_ms)),
            404 => Err(Error::NotFound(key.into())),
            _ => Err(self.http_err("HeadObject", &r)),
        }
    }

    fn staging_dir(&self) -> PathBuf {
        self.staging.clone()
    }

    fn io_stats(&self) -> IoStats {
        IoStats { read_ops: self.rd_ops.load(Ordering::Relaxed), read_bytes: self.rd_bytes.load(Ordering::Relaxed),
            write_ops: self.wr_ops.load(Ordering::Relaxed), write_bytes: self.wr_bytes.load(Ordering::Relaxed) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn http_date() {
        assert_eq!(parse_http_date_ms("Wed, 21 Oct 2015 07:28:00 GMT"), Some(1445412480000));
    }
    /// AWS SigV4 documentation example "GET Object" with Range (docs.aws.amazon.com, sigv4-header-based-auth).
    #[test]
    fn aws_published_vector_get_object_range() {
        let hs = vec![
            ("host".to_string(), "examplebucket.s3.amazonaws.com".to_string()),
            ("range".to_string(), "bytes=0-9".to_string()),
            ("x-amz-content-sha256".to_string(), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".to_string()),
            ("x-amz-date".to_string(), "20130524T000000Z".to_string()),
        ];
        let a = sigv4_authorization("GET", "/test.txt", "", &hs, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "20130524T000000Z", "us-east-1", "s3", "AKIAIOSFODNN7EXAMPLE", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY");
        assert!(a.ends_with("Signature=f0e8bdb87c964420e857bd35b5d6ed310bd44f0170aba48dd91039c6036bdb41"), "{a}");
    }
}
