use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use aws_config::environment::EnvironmentVariableRegionProvider;
use aws_config::meta::region::RegionProviderChain;
use aws_config::profile::{ProfileFileCredentialsProvider, ProfileFileRegionProvider};
use aws_config::retry::RetryConfig;
use aws_config::timeout::TimeoutConfig;
use aws_config::{BehaviorVersion, Region, SdkConfig};
use aws_credential_types::Credentials as Keys;
use aws_credential_types::provider::ProvideCredentials;
use aws_runtime::env_config::file::{EnvConfigFileKind as ProfileFileKind, EnvConfigFiles as ProfileFiles};
use aws_sdk_s3::Client;
use aws_sdk_s3::error::{ProvideErrorMetadata, SdkError};
use aws_sdk_s3::presigning::PresigningConfig;
use aws_sdk_s3::primitives::ByteStream;
use aws_sdk_s3::types::{Delete, Object, ObjectIdentifier, RequestPayer};
use aws_smithy_http_client::tls;
use aws_smithy_runtime_api::client::orchestrator::{HttpRequest, HttpResponse};
use aws_types::os_shim_internal::{Env, Fs};
use md5::{Digest, Md5};
use tokio::io::AsyncWriteExt;
use tokio::sync::OnceCell;

use crate::config::{Connection, Credentials};
use crate::location::{Location, expand, relative_path};
use crate::stats::Stats;
use crate::text;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Bucket,
    Prefix,
    Object,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub kind: Kind,
    /// Full key or prefix; the name, for a bucket.
    pub key: String,
    /// Relative to the listing, made safe to draw.
    pub name: String,
    pub size: u64,
    pub modified: Option<i64>,
    pub class: String,
    pub etag: String,
}

#[derive(Debug, Clone, Default)]
pub struct Page {
    pub entries: Vec<Entry>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Failure {
    pub code: String,
    pub message: String,
}

impl Failure {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self { code: String::new(), message: text::clean(&message.into()) }
    }

    pub fn denied(&self) -> bool {
        self.code.contains("AccessDenied") || self.code == "403" || self.code == "Forbidden"
    }
}

#[derive(Debug, Clone, Default)]
pub struct Head {
    pub bytes: Vec<u8>,
    pub total: u64,
    pub content_type: String,
    pub encoding: String,
    pub metadata: Vec<(String, String)>,
    /// Empty for STANDARD.
    pub class: String,
    /// `x-amz-restore` as sent.
    pub restore: String,
    /// In an archive tier and not restored: `bytes` is empty.
    pub archived: bool,
    pub encryption: String,
    pub kms_key: String,
    pub bucket_key: bool,
    pub lock: String,
    pub retain_until: Option<i64>,
    pub legal_hold: String,
    pub tags: Vec<(String, String)>,
    pub tags_failed: Option<Failure>,
}

/// GetObject and HeadObject name these fields alike.
macro_rules! head_of {
    ($out:expr) => {{
        let out = &$out;
        let name = |s: Option<&str>| text::clean(s.unwrap_or_default());
        let mut metadata: Vec<(String, String)> =
            out.metadata().into_iter().flatten().map(|(k, v)| (k.clone(), v.clone())).collect();
        metadata.sort();
        if let Some(v) = out.version_id() {
            metadata.push(("version id".into(), v.into()));
        }
        Head {
            total: unsigned(out.content_length()),
            content_type: out.content_type().unwrap_or_default().into(),
            encoding: out.content_encoding().unwrap_or_default().into(),
            metadata,
            class: name(out.storage_class().map(|c| c.as_str())),
            restore: name(out.restore()),
            encryption: name(out.server_side_encryption().map(|e| e.as_str())),
            kms_key: name(out.ssekms_key_id()),
            bucket_key: out.bucket_key_enabled() == Some(true),
            lock: name(out.object_lock_mode().map(|m| m.as_str())),
            retain_until: out.object_lock_retain_until_date().map(|t| t.secs()),
            legal_hold: name(out.object_lock_legal_hold_status().map(|s| s.as_str())),
            ..Head::default()
        }
    }};
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Presigned {
    /// In the order asked for.
    pub urls: Vec<String>,
    /// Seconds the credentials have left, where fewer than asked for: the URLs die with them.
    pub cut: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub kind: Kind,
    pub bucket: String,
    pub key: String,
    pub size: u64,
}

impl Target {
    pub fn uri(&self) -> String {
        match self.kind {
            Kind::Bucket => format!("s3://{}/", self.bucket),
            Kind::Prefix | Kind::Object => format!("s3://{}/{}", self.bucket, self.key),
        }
    }

    /// The `https://` address, as the console shows it; a custom endpoint keeps its scheme.
    pub fn url(&self, conn: &Connection) -> String {
        let bucket = &self.bucket;
        let path = if self.kind == Kind::Bucket { String::new() } else { escape(&self.key, b"-._~/") };
        // A dotted bucket breaks the virtual host's wildcard certificate.
        let path_style = conn.path_style || bucket.contains('.');
        let (scheme, host) = if conn.endpoint.is_empty() {
            let domain = if conn.region.starts_with("cn-") { "amazonaws.com.cn" } else { "amazonaws.com" };
            let host = match conn.region.as_str() {
                "" | "us-east-1" => format!("s3.{domain}"),
                region => format!("s3.{region}.{domain}"),
            };
            ("https", host)
        } else {
            let endpoint = conn.endpoint.trim_end_matches('/');
            endpoint.split_once("://").map_or(("https", endpoint.to_owned()), |(s, h)| (s, h.to_owned()))
        };
        if path_style {
            format!("{scheme}://{host}/{bucket}/{path}")
        } else {
            format!("{scheme}://{bucket}.{host}/{path}")
        }
    }

    pub fn arn(&self, region: &str) -> String {
        let partition = match region {
            r if r.starts_with("cn-") => "aws-cn",
            r if r.starts_with("us-gov-") => "aws-us-gov",
            _ => "aws",
        };
        match self.kind {
            Kind::Bucket => format!("arn:{partition}:s3:::{}", self.bucket),
            Kind::Prefix | Kind::Object => format!("arn:{partition}:s3:::{}/{}", self.bucket, self.key),
        }
    }

    /// The last path segment, without the delimiter; may be unusable as a file name.
    pub fn base(&self) -> &str {
        match self.kind {
            Kind::Bucket => &self.bucket,
            Kind::Prefix | Kind::Object => {
                let key = self.key.strip_suffix('/').unwrap_or(&self.key);
                key.rsplit('/').next().unwrap_or(key)
            }
        }
    }

    pub fn file_name(&self) -> String {
        relative_path(self.base()).map_or_else(|| "download".into(), |p| p.to_string_lossy().into_owned())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub bucket: String,
    pub key: String,
    pub size: u64,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub items: Vec<Item>,
    pub conflicts: usize,
    pub bytes: u64,
    /// Keys without a faithful local path.
    pub rejected: Vec<String>,
    pub dest: PathBuf,
}

/// Every key a deletion removes, listed before it is confirmed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Removal {
    pub bucket: String,
    pub keys: Vec<String>,
    pub bytes: u64,
}

/// Percent-encodes all but alphanumerics and `safe`.
fn escape(key: &str, safe: &[u8]) -> String {
    let mut out = String::with_capacity(key.len());
    for b in key.bytes() {
        if b.is_ascii_alphanumeric() || safe.contains(&b) {
            out.push(char::from(b));
        } else {
            out += &format!("%{b:02X}");
        }
    }
    out
}

/// DeleteObjects takes at most this many keys.
const DELETE_BATCH: usize = 1000;
/// Aims for 20 progress steps; rounding the batch up to one significant digit
/// (10, 20, … 100, 200, …) keeps the count round and can halve the steps.
const DELETE_STEPS: usize = 20;
const DELETE_MIN: usize = 10;

fn object(o: &Object, name: String) -> Entry {
    Entry {
        kind: Kind::Object,
        key: o.key().unwrap_or_default().into(),
        name,
        size: unsigned(o.size()),
        modified: o.last_modified().map(|t| t.secs()),
        class: o.storage_class().map(|c| c.as_str().to_owned()).unwrap_or_default(),
        etag: o.e_tag().unwrap_or_default().into(),
    }
}

fn delete_batch(total: usize) -> usize {
    let raw = total.div_ceil(DELETE_STEPS).max(DELETE_MIN);
    let unit = 10usize.pow(raw.ilog10());
    (raw.div_ceil(unit) * unit).min(DELETE_BATCH)
}

/// Outscale rejects DeleteObjects without a Content-MD5; the SDK sends only a CRC32.
fn content_md5(request: &mut HttpRequest) {
    if let Some(body) = request.body().bytes() {
        let digest = aws_smithy_types::base64::encode(Md5::digest(body));
        request.headers_mut().insert("content-md5", digest);
    }
}

pub struct Store {
    conn: Connection,
    home: Option<PathBuf>,
    base: OnceCell<Result<SdkConfig, Failure>>,
    clients: Mutex<HashMap<String, Client>>,
    regions: Mutex<HashMap<String, String>>,
}

impl Store {
    pub fn new(conn: Connection, home: Option<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            conn,
            home,
            base: OnceCell::new(),
            clients: Mutex::default(),
            regions: Mutex::default(),
        })
    }

    async fn base(&self) -> Result<&SdkConfig, Failure> {
        let base = self.base.get_or_init(|| sdk_config(&self.conn, self.home.as_deref())).await;
        base.as_ref().map_err(Clone::clone)
    }

    async fn client(&self, bucket: &str) -> Result<Client, Failure> {
        let base = self.base().await?;
        let region = lock(&self.regions).get(bucket).cloned().unwrap_or_default();
        let mut clients = lock(&self.clients);
        if let Some(client) = clients.get(&region) {
            return Ok(client.clone());
        }
        let mut builder = aws_sdk_s3::config::Builder::from(base).force_path_style(self.conn.path_style);
        if self.conn.accelerate {
            builder = builder.accelerate(true);
        }
        if !region.is_empty() {
            builder = builder.region(Region::new(region.clone()));
        }
        let client = Client::from_conf(builder.build());
        clients.insert(region, client.clone());
        Ok(client)
    }

    /// True when the response named another region, which is then used for the bucket.
    fn redirected<E>(&self, bucket: &str, error: &SdkError<E, HttpResponse>) -> bool {
        let Some(region) = error.raw_response().and_then(|r| r.headers().get("x-amz-bucket-region")) else {
            return false;
        };
        if bucket.is_empty() || !self.conn.endpoint.is_empty() {
            return false;
        }
        lock(&self.regions).insert(bucket.to_owned(), region.to_owned()).as_deref() != Some(region)
    }

    fn payer(&self) -> Option<RequestPayer> {
        self.conn.request_payer.then_some(RequestPayer::Requester)
    }

    pub async fn list(&self, at: &Location, token: Option<String>) -> Result<Page, Failure> {
        if at.is_root() {
            return self.buckets(token).await;
        }
        loop {
            let sent = self
                .client(&at.bucket)
                .await?
                .list_objects_v2()
                .bucket(&at.bucket)
                .prefix(&at.prefix)
                .delimiter("/")
                .set_continuation_token(token.clone())
                .set_request_payer(self.payer())
                .send()
                .await;
            let out = match sent {
                Ok(out) => out,
                Err(e) if self.redirected(&at.bucket, &e) => continue,
                Err(e) => return Err(describe(&e)),
            };
            let name = |key: &str| text::clean(key.strip_prefix(&at.prefix).unwrap_or(key));
            let mut entries = Vec::new();
            for p in out.common_prefixes() {
                let key = p.prefix().unwrap_or_default();
                entries.push(Entry {
                    kind: Kind::Prefix,
                    key: key.into(),
                    name: name(key),
                    size: 0,
                    modified: None,
                    class: String::new(),
                    etag: String::new(),
                });
            }
            // The zero-byte "directory" object is the listing itself.
            for o in out.contents().iter().filter(|o| o.key() != Some(&at.prefix)) {
                entries.push(object(o, name(o.key().unwrap_or_default())));
            }
            let next = out.next_continuation_token().filter(|_| out.is_truncated() == Some(true));
            return Ok(Page { entries, next: next.map(str::to_owned) });
        }
    }

    async fn buckets(&self, token: Option<String>) -> Result<Page, Failure> {
        let out = self
            .client("")
            .await?
            .list_buckets()
            .set_continuation_token(token)
            .send()
            .await
            .map_err(|e| describe(&e))?;
        let mut entries: Vec<Entry> = out
            .buckets()
            .iter()
            .map(|b| Entry {
                kind: Kind::Bucket,
                key: b.name().unwrap_or_default().into(),
                name: text::clean(b.name().unwrap_or_default()),
                size: 0,
                modified: b.creation_date().map(|t| t.secs()),
                class: String::new(),
                etag: String::new(),
            })
            .collect();
        // Some servers return them in creation order.
        entries.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(Page { entries, next: out.continuation_token().filter(|t| !t.is_empty()).map(str::to_owned) })
    }

    /// The first `limit` bytes. An archived object, which GetObject refuses,
    /// comes back with its details and no bytes.
    pub async fn head(&self, bucket: &str, key: &str, size: u64, limit: u64) -> Result<Head, Failure> {
        loop {
            // A range on an empty object is a 416.
            let range = (size > 0).then(|| format!("bytes=0-{}", limit.saturating_sub(1)));
            let sent = self
                .client(bucket)
                .await?
                .get_object()
                .bucket(bucket)
                .key(key)
                .set_range(range)
                .set_request_payer(self.payer())
                .send()
                .await;
            let mut out = match sent {
                Ok(out) => out,
                Err(e) if self.redirected(bucket, &e) => continue,
                Err(e) if e.code() == Some("InvalidObjectState") => return self.archived(bucket, key).await,
                Err(e) => return Err(describe(&e)),
            };
            let mut head = head_of!(out);
            head.total =
                out.content_range().and_then(|r| r.rsplit('/').next()?.parse().ok()).unwrap_or(head.total);
            let tagged = out.tag_count().is_some_and(|n| n > 0);
            let body = async {
                let mut bytes = Vec::new();
                // A server may ignore the range.
                while (bytes.len() as u64) < limit {
                    match out.body.next().await {
                        Some(chunk) => {
                            bytes.extend_from_slice(&chunk.map_err(|e| Failure::new(e.to_string()))?)
                        }
                        None => break,
                    }
                }
                bytes.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
                Ok::<_, Failure>(bytes)
            };
            let tags = async { if tagged { self.tags(bucket, key).await } else { Ok(vec![]) } };
            let (bytes, tags) = tokio::join!(body, tags);
            head.bytes = bytes?;
            match tags {
                Ok(tags) => head.tags = tags,
                Err(e) => head.tags_failed = Some(e),
            }
            return Ok(head);
        }
    }

    async fn archived(&self, bucket: &str, key: &str) -> Result<Head, Failure> {
        let out = self
            .call(bucket, |c| c.head_object().bucket(bucket).key(key).set_request_payer(self.payer()).send())
            .await?;
        let mut head = head_of!(out);
        head.archived = true;
        // HeadObject carries no tag count; some servers refuse tags of an archived object too.
        match self.tags(bucket, key).await {
            Ok(tags) => head.tags = tags,
            Err(e) if e.code == "InvalidObjectState" => {}
            Err(e) => head.tags_failed = Some(e),
        }
        Ok(head)
    }

    async fn tags(&self, bucket: &str, key: &str) -> Result<Vec<(String, String)>, Failure> {
        let out = self
            .call(bucket, |c| {
                c.get_object_tagging().bucket(bucket).key(key).set_request_payer(self.payer()).send()
            })
            .await?;
        Ok(out.tag_set().iter().map(|t| (text::clean(t.key()), text::clean(t.value()))).collect())
    }

    /// Sends what `op` builds, again in the bucket's region if it moved.
    pub(crate) async fn call<T, E, F>(&self, bucket: &str, op: impl Fn(Client) -> F) -> Result<T, Failure>
    where
        F: Future<Output = Result<T, SdkError<E, HttpResponse>>>,
        E: ProvideErrorMetadata + std::error::Error + 'static,
    {
        loop {
            match op(self.client(bucket).await?).await {
                Ok(out) => return Ok(out),
                Err(e) if self.redirected(bucket, &e) => {}
                Err(e) => return Err(describe(&e)),
            }
        }
    }

    /// The current version's ID; `null`, as S3 names it, where the bucket keeps none.
    pub async fn version(&self, bucket: &str, key: &str) -> Result<String, Failure> {
        loop {
            let sent = self
                .client(bucket)
                .await?
                .head_object()
                .bucket(bucket)
                .key(key)
                .set_request_payer(self.payer())
                .send()
                .await;
            return match sent {
                Ok(out) => Ok(out.version_id().unwrap_or("null").to_owned()),
                Err(e) if self.redirected(bucket, &e) => continue,
                Err(e) => Err(describe(&e)),
            };
        }
    }

    /// GET URLs signed locally. The credentials are resolved once and signed
    /// with as they are, so their expiry is the one the URLs share.
    pub async fn presign(&self, targets: &[Target], ttl: Duration) -> Result<Presigned, Failure> {
        let provider = self
            .base()
            .await?
            .credentials_provider()
            .ok_or_else(|| Failure::new("an anonymous connection cannot sign"))?;
        let keys = provider.provide_credentials().await.map_err(|e| Failure::new(deepest(&e)))?;
        let presigning = PresigningConfig::expires_in(ttl).map_err(|e| Failure::new(e.to_string()))?;
        let mut urls = vec![];
        for t in targets {
            let config =
                self.client(&t.bucket).await?.config().to_builder().credentials_provider(keys.clone());
            let signed = Client::from_conf(config.build())
                .get_object()
                .bucket(&t.bucket)
                .key(&t.key)
                .presigned(presigning.clone())
                .await
                .map_err(|e| describe(&e))?;
            urls.push(signed.uri().to_owned());
        }
        let left = keys.expiry().map(|at| at.duration_since(SystemTime::now()).unwrap_or_default().as_secs());
        Ok(Presigned { urls, cut: left.filter(|l| *l < ttl.as_secs()) })
    }

    /// Adds everything below the prefixes and buckets of `targets` to `stats`,
    /// reporting after each page.
    pub async fn measure(
        &self,
        targets: &[Target],
        stats: &mut Stats,
        mut progress: impl FnMut(&Stats),
    ) -> Result<(), Failure> {
        for target in targets.iter().filter(|t| t.kind != Kind::Object) {
            self.walk(&target.bucket, &target.key, |page| {
                for o in page {
                    stats.add(
                        o.key().unwrap_or_default(),
                        unsigned(o.size()),
                        o.last_modified().map(|t| t.secs()),
                        o.storage_class().map_or("", |c| c.as_str()),
                    );
                }
                progress(stats);
            })
            .await?;
        }
        Ok(())
    }

    /// Every object below `at` but its own marker, page by page, named relative to it.
    pub async fn find(&self, at: &Location, mut found: impl FnMut(Vec<Entry>)) -> Result<(), Failure> {
        self.walk(&at.bucket, &at.prefix, |page| {
            let entries = page
                .iter()
                .filter_map(|o| {
                    let rel = o.key()?.strip_prefix(&at.prefix).filter(|r| !r.is_empty())?;
                    Some(object(o, text::clean(rel)))
                })
                .collect();
            found(entries);
        })
        .await
    }

    /// Every object below a prefix, page by page.
    async fn walk(
        &self,
        bucket: &str,
        prefix: &str,
        mut found: impl FnMut(&[Object]),
    ) -> Result<(), Failure> {
        let mut token = None;
        loop {
            let sent = self
                .client(bucket)
                .await?
                .list_objects_v2()
                .bucket(bucket)
                .prefix(prefix)
                .set_continuation_token(token.clone())
                .set_request_payer(self.payer())
                .send()
                .await;
            let out = match sent {
                Ok(out) => out,
                Err(e) if self.redirected(bucket, &e) => continue,
                Err(e) => return Err(describe(&e)),
            };
            found(out.contents());
            token = out.next_continuation_token().map(str::to_owned);
            if out.is_truncated() != Some(true) || token.is_none() {
                return Ok(());
            }
        }
    }

    /// The keys of objects, and of everything below prefixes. Buckets are refused.
    pub async fn removal(&self, targets: &[Target]) -> Result<Removal, Failure> {
        let mut removal = Removal::default();
        for target in targets {
            if target.kind == Kind::Bucket {
                return Err(Failure::new("buckets are not deleted"));
            }
            if !removal.bucket.is_empty() && removal.bucket != target.bucket {
                return Err(Failure::new("a deletion stays within one bucket"));
            }
            removal.bucket.clone_from(&target.bucket);
            if target.kind == Kind::Object {
                removal.keys.push(target.key.clone());
                removal.bytes += target.size;
                continue;
            }
            let Removal { keys, bytes, .. } = &mut removal;
            self.walk(&target.bucket, &target.key, |page| {
                for o in page {
                    keys.push(o.key().unwrap_or_default().to_owned());
                    *bytes += unsigned(o.size());
                }
            })
            .await?;
        }
        removal.keys.sort();
        removal.keys.dedup();
        Ok(removal)
    }

    /// Reports after each batch: keys deleted, and a message per key refused.
    pub async fn delete(
        &self,
        removal: &Removal,
        mut progress: impl FnMut(usize, Vec<String>),
    ) -> Result<(), Failure> {
        if !self.conn.writable {
            return Err(Failure::new("the connection is read-only"));
        }
        let bucket = &removal.bucket;
        for batch in removal.keys.chunks(delete_batch(removal.keys.len())) {
            let ids = batch
                .iter()
                .map(|k| ObjectIdentifier::builder().key(k).build().map_err(|e| Failure::new(e.to_string())))
                .collect::<Result<Vec<_>, _>>()?;
            let delete = Delete::builder()
                .set_objects(Some(ids))
                .quiet(true)
                .build()
                .map_err(|e| Failure::new(e.to_string()))?;
            let out = loop {
                let sent = self
                    .client(bucket)
                    .await?
                    .delete_objects()
                    .bucket(bucket)
                    .delete(delete.clone())
                    .set_request_payer(self.payer())
                    .customize()
                    .mutate_request(content_md5)
                    .send()
                    .await;
                match sent {
                    Ok(out) => break out,
                    Err(e) if self.redirected(bucket, &e) => {}
                    Err(e) => return Err(describe(&e)),
                }
            };
            let errors: Vec<String> = out
                .errors()
                .iter()
                .map(|e| {
                    let what = e.code().or(e.message()).unwrap_or("refused");
                    text::clean(&format!("{}: {what}", e.key().unwrap_or_default()))
                })
                .collect();
            progress(batch.len().saturating_sub(errors.len()), errors);
        }
        Ok(())
    }

    /// A lone object is written to `input` itself unless that names a directory;
    /// a lone prefix's contents go into it; several targets each go below it.
    pub async fn plan(&self, targets: &[Target], input: &str, cwd: &Path) -> Result<Plan, Failure> {
        let dest = expand(input, self.home.as_deref(), cwd);
        let mut plan = Plan { dest: dest.clone(), ..Plan::default() };
        let lone = targets.len() == 1;
        for target in targets {
            if target.kind == Kind::Object {
                let path = if lone && !input.trim_end().ends_with('/') && !dest.is_dir() {
                    Some(dest.clone())
                } else if lone {
                    Some(dest.join(target.file_name()))
                } else {
                    relative_path(target.base()).map(|p| dest.join(p))
                };
                // `base` drops the slash of a key that only looks like a directory.
                match path.filter(|_| lone || !target.key.ends_with('/')) {
                    Some(path) => plan.items.push(Item {
                        bucket: target.bucket.clone(),
                        key: target.key.clone(),
                        size: target.size,
                        path,
                    }),
                    None => plan.rejected.push(target.key.clone()),
                }
                continue;
            }
            let root =
                if lone { Some(dest.clone()) } else { relative_path(target.base()).map(|p| dest.join(p)) };
            let Some(root) = root else {
                plan.rejected.push(target.key.clone());
                continue;
            };
            let prefix = if target.kind == Kind::Bucket { "" } else { target.key.as_str() };
            let Plan { items, rejected, .. } = &mut plan;
            self.walk(&target.bucket, prefix, |page| {
                for o in page {
                    let (key, size) = (o.key().unwrap_or_default(), unsigned(o.size()));
                    let rest = key.strip_prefix(prefix).unwrap_or(key);
                    match relative_path(rest) {
                        Some(rel) => items.push(Item {
                            bucket: target.bucket.clone(),
                            key: key.to_owned(),
                            size,
                            path: root.join(rel),
                        }),
                        // Directory markers.
                        None if size == 0 && (rest.is_empty() || rest.ends_with('/')) => {}
                        None => rejected.push(key.to_owned()),
                    }
                }
            })
            .await?;
        }
        plan.conflicts = plan.items.iter().filter(|i| i.path.symlink_metadata().is_ok()).count();
        plan.bytes = plan.items.iter().map(|i| i.size).sum();
        Ok(plan)
    }

    /// Through a temporary sibling, so an interrupted download never looks complete.
    /// `false` when the file exists and `overwrite` is off.
    pub async fn download(
        &self,
        item: &Item,
        overwrite: bool,
        tag: &str,
        mut progress: impl FnMut(u64),
    ) -> Result<bool, Failure> {
        let io = |e: std::io::Error| Failure::new(format!("{}: {e}", item.path.display()));
        if !overwrite && item.path.symlink_metadata().is_ok() {
            return Ok(false);
        }
        if item.path.is_dir() {
            return Err(Failure::new(format!("{} is a directory", item.path.display())));
        }
        let dir = item.path.parent().unwrap_or(Path::new("."));
        tokio::fs::create_dir_all(dir).await.map_err(io)?;
        let part = Part(dir.join(format!(".seeek-{}-{tag}.part", std::process::id())));
        self.fetch(&item.bucket, &item.key, &part.0, &mut progress).await?;
        if !overwrite && item.path.symlink_metadata().is_ok() {
            return Ok(false);
        }
        tokio::fs::rename(&part.0, &item.path).await.map_err(io)?;
        Ok(true)
    }
}

impl Store {
    /// Writes the whole object to `path`, which must not exist; returns its ETag.
    pub async fn fetch(
        &self,
        bucket: &str,
        key: &str,
        path: &Path,
        mut progress: impl FnMut(u64),
    ) -> Result<String, Failure> {
        let io = |e: std::io::Error| Failure::new(format!("{}: {e}", path.display()));
        let mut out = self
            .call(bucket, |c| c.get_object().bucket(bucket).key(key).set_request_payer(self.payer()).send())
            .await?;
        let expected = out.content_length();
        let mut written = 0u64;
        let mut file =
            tokio::fs::OpenOptions::new().write(true).create_new(true).open(path).await.map_err(io)?;
        while let Some(chunk) = out.body.next().await {
            let chunk = chunk.map_err(|e| Failure::new(format!("{key}: {e}")))?;
            file.write_all(&chunk).await.map_err(io)?;
            written += chunk.len() as u64;
            progress(chunk.len() as u64);
        }
        file.flush().await.map_err(io)?;
        if expected.is_some_and(|e| unsigned(Some(e)) != written) {
            return Err(Failure::new(format!("{key}: the connection closed early")));
        }
        Ok(out.e_tag().unwrap_or_default().to_owned())
    }

    /// Replaces the object with `path` unless its ETag is no longer `etag`.
    /// Its type, metadata, tags, storage class and encryption are kept; lock
    /// settings follow the bucket's default.
    pub async fn upload(&self, bucket: &str, key: &str, path: &Path, etag: &str) -> Result<(), Failure> {
        if !self.conn.writable {
            return Err(Failure::new("the connection is read-only"));
        }
        let head = self
            .call(bucket, |c| c.head_object().bucket(bucket).key(key).set_request_payer(self.payer()).send())
            .await?;
        if head.e_tag() != Some(etag) {
            return Err(Failure {
                code: "PreconditionFailed".into(),
                message: "the object changed since it was opened".into(),
            });
        }
        let tags = self
            .call(bucket, |c| {
                c.get_object_tagging().bucket(bucket).key(key).set_request_payer(self.payer()).send()
            })
            .await
            .map_err(|e| Failure::new(format!("cannot read its tags to keep them: {}", e.message)))?;
        let tagging = tags
            .tag_set()
            .iter()
            .map(|t| format!("{}={}", escape(t.key(), b"-._~"), escape(t.value(), b"-._~")))
            .collect::<Vec<_>>()
            .join("&");
        // Servers without conditional writes refuse the header; the HEAD above stands in.
        let mut conditional = true;
        loop {
            let body = ByteStream::from_path(path)
                .await
                .map_err(|e| Failure::new(format!("{}: {e}", path.display())))?;
            let sent = self
                .client(bucket)
                .await?
                .put_object()
                .bucket(bucket)
                .key(key)
                .body(body)
                .set_if_match(conditional.then(|| etag.to_owned()))
                .set_content_type(head.content_type().map(str::to_owned))
                .set_content_encoding(head.content_encoding().map(str::to_owned))
                .set_content_language(head.content_language().map(str::to_owned))
                .set_content_disposition(head.content_disposition().map(str::to_owned))
                .set_cache_control(head.cache_control().map(str::to_owned))
                .set_website_redirect_location(head.website_redirect_location().map(str::to_owned))
                .set_metadata(head.metadata().cloned())
                .set_storage_class(head.storage_class().cloned())
                .set_server_side_encryption(head.server_side_encryption().cloned())
                .set_ssekms_key_id(head.ssekms_key_id().map(str::to_owned))
                .set_bucket_key_enabled(head.bucket_key_enabled())
                .set_tagging((!tagging.is_empty()).then(|| tagging.clone()))
                .set_request_payer(self.payer())
                .send()
                .await;
            match sent {
                Ok(_) => return Ok(()),
                Err(e) if self.redirected(bucket, &e) => {}
                Err(e) if conditional && e.code() == Some("NotImplemented") => conditional = false,
                Err(e) if e.code() == Some("PreconditionFailed") => {
                    return Err(Failure {
                        code: "PreconditionFailed".into(),
                        message: "the object changed since it was opened".into(),
                    });
                }
                Err(e) => return Err(describe(&e)),
            }
        }
    }
}

/// Removes the file when dropped, cancellation included; after the rename there is none.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn unsigned(n: Option<i64>) -> u64 {
    u64::try_from(n.unwrap_or(0)).unwrap_or(0)
}

fn profile_files(conn: &Connection, home: Option<&Path>) -> Option<ProfileFiles> {
    let (config, credentials) = (&conn.config_file, &conn.credentials_file);
    if config.is_empty() && credentials.is_empty() {
        return None;
    }
    let mut files = ProfileFiles::builder()
        .include_default_config_file(config.is_empty())
        .include_default_credentials_file(credentials.is_empty());
    for (kind, path) in [(ProfileFileKind::Config, config), (ProfileFileKind::Credentials, credentials)] {
        if !path.is_empty() {
            files = files.with_file(kind, expand(path, home, Path::new("")));
        }
    }
    Some(files.build())
}

async fn sdk_config(conn: &Connection, home: Option<&Path>) -> Result<SdkConfig, Failure> {
    let files = profile_files(conn, home);
    let mut region_file = ProfileFileRegionProvider::builder();
    let mut loader = aws_config::defaults(BehaviorVersion::latest())
        .retry_config(RetryConfig::standard().with_max_attempts(conn.max_attempts))
        .timeout_config(
            TimeoutConfig::builder()
                .connect_timeout(Duration::from_secs(conn.connect_timeout))
                .read_timeout(Duration::from_secs(conn.read_timeout))
                .build(),
        );
    if let Some(files) = &files {
        loader = loader.profile_files(files.clone());
        region_file = region_file.profile_files(files.clone());
    }
    match &conn.credentials {
        Credentials::Chain => {}
        Credentials::Profile(name) => {
            // The default chain prefers AWS_ACCESS_KEY_ID over an explicitly named profile.
            let mut provider = ProfileFileCredentialsProvider::builder().profile_name(name);
            if let Some(files) = &files {
                provider = provider.profile_files(files.clone());
            }
            region_file = region_file.profile_name(name);
            loader = loader.profile_name(name).credentials_provider(provider.build());
        }
        Credentials::Static { id, secret, token } => {
            if secret.is_empty() {
                return Err(Failure::new("access_key_id is set without secret_access_key"));
            }
            loader = loader.credentials_provider(Keys::new(id, secret, token.clone(), None, "seeek"));
        }
        Credentials::Anonymous => loader = loader.no_credentials(),
    }
    // Not the SDK's own chain: it ends in a slow instance-metadata probe.
    let region =
        RegionProviderChain::first_try((!conn.region.is_empty()).then(|| Region::new(conn.region.clone())))
            .or_else(EnvironmentVariableRegionProvider::new())
            .or_else(region_file.build())
            .or_else("us-east-1");
    loader = loader.region(region);
    if !conn.endpoint.is_empty() {
        loader = loader.endpoint_url(&conn.endpoint);
    }
    if conn.fips {
        loader = loader.use_fips(true);
    }
    if conn.dualstack {
        loader = loader.use_dual_stack(true);
    }
    if !conn.ca_bundle.is_empty() {
        let path = expand(&conn.ca_bundle, home, Path::new(""));
        let bad = |why: String| Failure::new(format!("ca_bundle {}: {why}", path.display()));
        let pem = std::fs::read(&path).map_err(|e| bad(e.to_string()))?;
        // The SDK panics on a trust store it cannot parse.
        if !pem.windows(27).any(|w| w == b"-----BEGIN CERTIFICATE-----") {
            return Err(bad("no PEM certificate in it".into()));
        }
        let context = tls::TlsContext::builder()
            .with_trust_store(tls::TrustStore::default().with_native_roots(true).with_pem_certificate(pem))
            .build()
            .map_err(|e| bad(e.to_string()))?;
        loader = loader.http_client(
            aws_smithy_http_client::Builder::new()
                .tls_provider(tls::Provider::Rustls(tls::rustls_provider::CryptoMode::AwsLc))
                .tls_context(context)
                .build_https(),
        );
    }
    Ok(loader.load().await)
}

fn describe<E>(error: &SdkError<E, HttpResponse>) -> Failure
where
    E: ProvideErrorMetadata + std::error::Error + 'static,
{
    if let SdkError::ServiceError(service) = error {
        let status = service.raw().status().as_u16().to_string();
        let code = service.err().code().unwrap_or(&status).to_owned();
        let message = service.err().message().unwrap_or("the server sent no message");
        return Failure { message: text::clean(&format!("{code}: {message}")), code };
    }
    // The outer layers only say "dispatch failure".
    Failure::new(deepest(error))
}

fn deepest(error: &(dyn std::error::Error + 'static)) -> String {
    let mut cause = error;
    while let Some(source) = cause.source() {
        cause = source;
    }
    cause.to_string()
}

/// Names in the AWS files, in the order `aws configure list-profiles` uses.
pub async fn profiles(conn: &Connection, home: Option<&Path>) -> Vec<String> {
    let files = profile_files(conn, home).unwrap_or_default();
    let loaded = aws_config::profile::load(&Fs::real(), &Env::real(), &files, None).await;
    let mut names: Vec<String> =
        loaded.map(|set| set.profiles().map(str::to_owned).collect()).unwrap_or_default();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use aws_smithy_types::body::SdkBody;

    use super::*;

    #[test]
    fn content_md5_is_the_base64_digest_of_the_body() {
        let mut request = HttpRequest::new(SdkBody::from("hello"));
        content_md5(&mut request);
        assert_eq!(request.headers().get("content-md5"), Some("XUFAKrxLKna5cZ2REBfFkg=="));
    }

    #[test]
    fn delete_batches_are_round_and_within_the_api_limit() {
        assert_eq!(delete_batch(0), 10);
        assert_eq!(delete_batch(180), 10);
        assert_eq!(delete_batch(1212), 70);
        assert_eq!(delete_batch(4000), 200);
        assert_eq!(delete_batch(6860), 400);
        assert_eq!(delete_batch(20_000), 1000);
        assert_eq!(delete_batch(1_000_000), 1000);
    }

    fn conn(flags: &[(&str, &str)]) -> Connection {
        let flags = flags.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        let sources = crate::config::Sources { flags, ..Default::default() };
        crate::config::Config::load(&sources).unwrap().connection()
    }

    fn object(bucket: &str, key: &str) -> Target {
        Target { kind: Kind::Object, bucket: bucket.into(), key: key.into(), size: 0 }
    }

    #[test]
    fn urls_follow_the_endpoint_and_escape_the_key() {
        let t = object("b", "a dir/ü&x.txt");
        assert_eq!(t.url(&conn(&[])), "https://b.s3.amazonaws.com/a%20dir/%C3%BC%26x.txt");
        assert_eq!(
            t.url(&conn(&[("region", "eu-west-3")])),
            "https://b.s3.eu-west-3.amazonaws.com/a%20dir/%C3%BC%26x.txt"
        );
        assert_eq!(
            object("b.c", "k").url(&conn(&[("region", "cn-north-1")])),
            "https://s3.cn-north-1.amazonaws.com.cn/b.c/k"
        );
        assert_eq!(object("b", "k").url(&conn(&[("endpoint", "http://h:9000/")])), "http://h:9000/b/k");
        let virtual_host = conn(&[("endpoint", "https://h.example"), ("path_style", "false")]);
        assert_eq!(object("b", "k").url(&virtual_host), "https://b.h.example/k");
        let bucket = Target { kind: Kind::Bucket, ..object("b", "") };
        assert_eq!(bucket.url(&conn(&[])), "https://b.s3.amazonaws.com/");
    }

    #[test]
    fn arns_name_the_partition() {
        assert_eq!(object("b", "k/x").arn(""), "arn:aws:s3:::b/k/x");
        assert_eq!(object("b", "k").arn("us-gov-west-1"), "arn:aws-us-gov:s3:::b/k");
        assert_eq!(Target { kind: Kind::Bucket, ..object("b", "") }.arn("cn-north-1"), "arn:aws-cn:s3:::b");
    }
}
