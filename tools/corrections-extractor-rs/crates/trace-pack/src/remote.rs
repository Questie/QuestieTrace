//! A bucket of packs that is only read: its listing, and ranges of its objects.
//!
//! A tool that cannot hold the archive on disk reads it from here
//! ([`crate::source::list_remote`]). The archive bucket is production: nothing in this module
//! can upload to it or delete from it.
//!
//! [`S3Reader`] signs every request in its URL and sends it as a plain HTTP call, on the calling
//! thread. A request that got no answer, or a server error for one, is sent again. The compactor
//! has a client of its own for the same bucket (`trace-compactor/src/s3.rs`), which also writes;
//! the timeouts and the rules for sending a request again are taken from it.

use anyhow::{anyhow, bail, Context, Result};
use rusty_s3::actions::ListObjectsV2;
use rusty_s3::{Credentials, S3Action, UrlStyle};
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use ureq::config::Config;
use ureq::http::{Response, Uri};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use ureq::Body;

/// Where the packs are in the archive bucket: `packs/YYYY/MM/DD/HH-<md5>.pack`.
pub const PACKS: &str = "packs/";

/// One object of a listing.
#[derive(Clone, Debug, PartialEq)]
pub struct Listed {
    pub key: String,
    pub size: u64,
    /// The provider's checksum of the content, which changes when the object does.
    pub etag: String,
}

/// A bucket as a reader uses it.
pub trait ReadBucket: Send + Sync {
    /// The bucket's name, for messages.
    fn name(&self) -> &str;
    /// Every object whose key starts with `prefix`, or an error: never part of them.
    fn list(&self, prefix: &str) -> Result<Vec<Listed>>;
    /// These bytes of the object, which must hold them all, while it is still the object with
    /// this ETag. A pack is rewritten when a submission is removed from it; ranges of the pack
    /// as it was listed would then be other bytes.
    fn get_range(&self, key: &str, etag: &str, range: Range<u64>) -> Result<Vec<u8>>;
}

/// How long a signed URL is accepted. A request starts within moments of being signed.
const SIGNATURE_LIFETIME: Duration = Duration::from_secs(15 * 60);

/// How often a request is tried. A run is hours of downloads, which one short outage must not
/// end: with the pause below, that is about a minute of waiting in all.
const ATTEMPTS: u32 = 8;

/// More connections than any run has threads. Those kept for reuse are limited to three by
/// default: with more threads than that, nearly every request then opens one, and looks up
/// the provider's address to do so.
const CONNECTIONS_KEPT: usize = 64;

/// The longest one request may take. Without it a connection that stalls would hold the run
/// for good.
const LONGEST_REQUEST: Duration = Duration::from_secs(30 * 60);

/// How long the connection may be silent while a response is read. A run waits for each of its
/// downloads, so one dead connection would idle a thread until [`LONGEST_REQUEST`].
const LONGEST_SILENCE: Duration = Duration::from_secs(60);

/// How long the provider may take to start answering a request.
const LONGEST_ANSWER: Duration = Duration::from_secs(5 * 60);

/// How long the provider's address is used before it is looked up again.
const ADDRESS_KEPT: Duration = Duration::from_secs(5 * 60);

/// Looks a host's address up once in a while, not for every request.
///
/// ureq resolves the host before each request, also when the request then goes over a
/// connection it kept. A run makes thousands of requests, and a resolver that drops some of
/// that many lookups fails requests that needed none: on 2026-12-05, under WSL, 28 threads
/// reading pack indexes got 12 requests a second through, the rest of the time paused after
/// lookups that failed. An address is only needed to open a connection.
#[derive(Debug)]
struct KeptAddress<R> {
    lookup: R,
    kept_for: Duration,
    /// The host last looked up, when, and its addresses. Held while a lookup is made, so
    /// that threads that start together make one.
    kept: Mutex<Option<(String, Instant, ResolvedSocketAddrs)>>,
}

impl<R> KeptAddress<R> {
    fn new(lookup: R, kept_for: Duration) -> Self {
        KeptAddress {
            lookup,
            kept_for,
            kept: Mutex::new(None),
        }
    }
}

impl<R: Resolver> Resolver for KeptAddress<R> {
    fn resolve(&self, uri: &Uri, config: &Config, timeout: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let host = format!(
            "{}://{}",
            uri.scheme_str().unwrap_or_default(),
            uri.authority().map_or("", |authority| authority.as_str())
        );
        let mut kept = self.kept.lock().expect("no holder panics");
        let of_host = kept.as_ref().filter(|(kept_host, ..)| *kept_host == host);
        if let Some((_, _, addresses)) = of_host.filter(|(_, at, _)| at.elapsed() < self.kept_for) {
            return Ok(addresses.clone());
        }
        match self.lookup.resolve(uri, config, timeout) {
            Ok(addresses) => {
                *kept = Some((host, Instant::now(), addresses.clone()));
                Ok(addresses)
            }
            // The address it had is better than none.
            Err(error) => of_host.map(|(_, _, addresses)| addresses.clone()).ok_or(error),
        }
    }
}

/// The agent every request of a reader goes through.
fn agent(resolver: impl Resolver) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        // Statuses are read here: 404 is an answer, not a failure.
        .http_status_as_error(false)
        // A signed URL is for one address: what a redirect leads to is not the bucket.
        .max_redirects(0)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(LONGEST_ANSWER))
        .timeout_per_read(Some(LONGEST_SILENCE))
        .timeout_global(Some(LONGEST_REQUEST))
        .max_idle_connections(CONNECTIONS_KEPT)
        .max_idle_connections_per_host(CONNECTIONS_KEPT)
        .build();
    // The parts are ureq's own, the resolver apart. `unversioned` may change between ureq's
    // minor versions: Cargo.lock pins the one this was written against.
    ureq::Agent::with_parts(config, DefaultConnector::new(), resolver)
}

/// An S3-compatible bucket, reached with a key that only needs to read.
pub struct S3Reader {
    bucket: rusty_s3::Bucket,
    credentials: Credentials,
    agent: ureq::Agent,
    /// Between two attempts at one request, times the number of attempts made.
    pause: Duration,
}

/// Why one attempt at a request failed.
#[derive(Debug)]
enum Failure {
    /// No answer, or the provider's own trouble: the request may be sent again.
    Transient(anyhow::Error),
    /// The provider's answer to this request. Sending it again would get the same.
    Final(anyhow::Error),
}

/// Runs `attempt` until it succeeds, fails for good, or has failed `attempts` times.
fn retrying<T>(attempts: u32, pause: Duration, mut attempt: impl FnMut() -> Result<T, Failure>) -> Result<T> {
    for tried in 1.. {
        match attempt() {
            Ok(answer) => return Ok(answer),
            Err(Failure::Final(error)) => return Err(error),
            Err(Failure::Transient(error)) if tried == attempts => return Err(error),
            Err(Failure::Transient(_)) => std::thread::sleep(pause * tried),
        }
    }
    unreachable!("the loop returns")
}

/// Whether a status is the provider's trouble and not its answer: a server error, or a
/// request to slow down.
fn is_transient(status: u16) -> bool {
    status >= 500 || status == 429
}

/// What to say about a request that got no answer. The URL carries the request's signature,
/// so an error that quotes it is not repeated.
fn without_signature(reason: String) -> String {
    if reason.contains("X-Amz-") {
        "the request failed".into()
    } else {
        reason
    }
}

impl S3Reader {
    /// `endpoint` is the provider's URL, such as `https://s3.uk.io.cloud.ovh.net`. The bucket
    /// is addressed in the path, which every S3-compatible provider accepts.
    pub fn new(endpoint: &str, region: &str, name: &str, access_key: &str, secret_key: &str) -> Result<Self> {
        let endpoint = endpoint.parse().with_context(|| format!("{endpoint} is not a URL"))?;
        let bucket = rusty_s3::Bucket::new(endpoint, UrlStyle::Path, name.to_owned(), region.to_owned()).context("the bucket's address")?;
        Ok(S3Reader {
            bucket,
            credentials: Credentials::new(access_key, secret_key),
            agent: agent(KeptAddress::new(DefaultResolver::default(), ADDRESS_KEPT)),
            pause: Duration::from_secs(2),
        })
    }

    /// A request that ended without the provider's answer.
    fn unanswered(&self, operation: &str, key: &str, error: ureq::Error) -> Failure {
        let reason = without_signature(error.to_string());
        Failure::Transient(anyhow!("bucket {}: {operation} of {key}: {reason}", self.bucket.name()))
    }

    /// An answer that is not the one the operation needs. The provider's error code is kept
    /// for diagnosis; its message, which can repeat request details, is not.
    fn unexpected(&self, operation: &str, key: &str, mut response: Response<Body>) -> Failure {
        let status = response.status().as_u16();
        let body = response.body_mut().with_config().limit(64 << 10).read_to_string().unwrap_or_default();
        let code = body
            .split_once("<Code>")
            .and_then(|(_, rest)| rest.split_once("</Code>"))
            .map_or("", |(code, _)| code);
        let error = anyhow!("bucket {}: {operation} of {key} returned HTTP {status} {code}", self.bucket.name());
        if is_transient(status) {
            Failure::Transient(error)
        } else {
            Failure::Final(error)
        }
    }

    /// One page of a listing, and the token of the next page when there is one.
    fn list_page(&self, prefix: &str, continuation: Option<&str>) -> Result<(Vec<Listed>, Option<String>)> {
        retrying(ATTEMPTS, self.pause, || {
            let mut action = self.bucket.list_objects_v2(Some(&self.credentials));
            action.with_prefix(prefix);
            if let Some(token) = continuation {
                action.with_continuation_token(token);
            }
            let url = action.sign(SIGNATURE_LIFETIME);
            let mut response = self.agent.get(url.as_str()).call().map_err(|error| self.unanswered("listing", prefix, error))?;
            if response.status() != 200 {
                return Err(self.unexpected("listing", prefix, response));
            }
            let text = response.body_mut().with_config().limit(64 << 20).read_to_string();
            let text = text.map_err(|error| self.unanswered("listing", prefix, error))?;

            // A page that cannot be read whole is no page: a listing is all of the objects or
            // an error.
            let unreadable = |what: &str| Failure::Final(anyhow!("bucket {}: listing of {prefix}: {what}", self.bucket.name()));
            let page = ListObjectsV2::parse_response(&text).map_err(|error| unreadable(&error.to_string()))?;
            let mut listed = Vec::with_capacity(page.contents.len());
            for object in page.contents {
                let (Some(size), Some(etag)) = (object.size, &object.etag) else {
                    return Err(unreadable("an object is listed without its size or ETag"));
                };
                listed.push(Listed {
                    size,
                    etag: etag.trim_matches('"').to_owned(),
                    key: object.key,
                });
            }
            Ok((listed, page.next_continuation_token))
        })
    }
}

impl ReadBucket for S3Reader {
    fn name(&self) -> &str {
        self.bucket.name()
    }

    fn list(&self, prefix: &str) -> Result<Vec<Listed>> {
        let (mut listed, mut next) = self.list_page(prefix, None)?;
        while let Some(token) = next {
            let (page, following) = self.list_page(prefix, Some(&token))?;
            listed.extend(page);
            next = following;
        }
        Ok(listed)
    }

    fn get_range(&self, key: &str, etag: &str, range: Range<u64>) -> Result<Vec<u8>> {
        let wanted = range.end.saturating_sub(range.start);
        if wanted == 0 {
            bail!("bucket {}: download of no bytes of {key}", self.bucket.name());
        }
        // HTTP names the last byte, not the one after it.
        let bytes = format!("bytes={}-{}", range.start, range.end - 1);
        let unchanged = format!("\"{etag}\"");
        retrying(ATTEMPTS, self.pause, || {
            let url = self.bucket.get_object(Some(&self.credentials), key).sign(SIGNATURE_LIFETIME);
            let sent = self.agent.get(url.as_str()).header("range", &bytes).header("if-match", &unchanged).call();
            let mut response = sent.map_err(|error| self.unanswered("download", key, error))?;
            match response.status().as_u16() {
                206 => {
                    let body = response.body_mut().with_config().limit(wanted + 1).read_to_vec();
                    let body = body.map_err(|error| self.unanswered("download", key, error))?;
                    // A range that reaches past the object's end is answered with what there is.
                    if body.len() as u64 != wanted {
                        return Err(Failure::Final(anyhow!(
                            "bucket {}: download of {bytes} of {key} returned {} bytes",
                            self.bucket.name(),
                            body.len()
                        )));
                    }
                    Ok(body)
                }
                404 => Err(Failure::Final(anyhow!(
                    "bucket {}: {key} is gone since it was listed: run again",
                    self.bucket.name()
                ))),
                412 => Err(Failure::Final(anyhow!(
                    "bucket {}: {key} changed since it was listed: run again",
                    self.bucket.name()
                ))),
                _ => Err(self.unexpected("download", key, response)),
            }
        })
    }
}

/// The bucket `remote` names, with the key rclone has for it.
///
/// `remote` is `<rclone remote>:<bucket>`, such as `ovhcloud-uk:intake-archive-bucket`: the name
/// the team's rclone commands use. The remote's endpoint, region and key are read from the
/// rclone configuration file; rclone itself is not needed. `rclone_config` names that file; without
/// it, it is `$RCLONE_CONFIG` or the file rclone uses by default.
pub fn open(remote: &str, rclone_config: Option<&Path>) -> Result<S3Reader> {
    let (name, bucket) = remote
        .split_once(':')
        .filter(|(name, bucket)| !name.is_empty() && !bucket.is_empty() && !bucket.contains('/'))
        .with_context(|| format!("\"{remote}\" is not <rclone remote>:<bucket>, such as ovhcloud-uk:intake-archive-bucket"))?;
    let path = rclone_config_path(rclone_config)?;
    let text = std::fs::read_to_string(&path).with_context(|| format!("reading the rclone configuration {}", path.display()))?;
    let settings = rclone_remote(&text, name).with_context(|| format!("the rclone configuration {}", path.display()))?;
    S3Reader::new(
        &settings.endpoint,
        &settings.region,
        bucket,
        &settings.access_key_id,
        &settings.secret_access_key,
    )
}

/// The rclone configuration file: the one named, or `$RCLONE_CONFIG`, or the first that exists
/// of the places rclone looks in.
fn rclone_config_path(named: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = named {
        return Ok(path.to_owned());
    }
    if let Some(path) = std::env::var_os("RCLONE_CONFIG").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    let home = |variable: &str, rest: &str| {
        std::env::var_os(variable)
            .filter(|home| !home.is_empty())
            .map(|home| PathBuf::from(home).join(rest))
    };
    let places = [
        home("XDG_CONFIG_HOME", "rclone/rclone.conf"),
        home("HOME", ".config/rclone/rclone.conf"),
        home("APPDATA", "rclone/rclone.conf"),
        home("HOME", ".rclone.conf"),
    ];
    let places: Vec<PathBuf> = places.into_iter().flatten().collect();
    places.iter().find(|path| path.is_file()).cloned().with_context(|| {
        let looked: Vec<String> = places.iter().map(|path| path.display().to_string()).collect();
        format!(
            "no rclone configuration found (looked for {}): name it with --rclone-config or RCLONE_CONFIG",
            looked.join(", ")
        )
    })
}

/// What an rclone configuration says about one S3 remote.
struct RcloneRemote {
    endpoint: String,
    region: String,
    access_key_id: String,
    secret_access_key: String,
}

/// The settings of remote `name` in an rclone configuration (`[name]`, then `key = value` lines).
/// Errors name the setting that is missing, never a value: the file holds the key.
fn rclone_remote(config: &str, name: &str) -> Result<RcloneRemote> {
    if config.trim_start().starts_with("# Encrypted rclone configuration File") {
        bail!("is encrypted: point --rclone-config at one that is not");
    }
    let mut section = None;
    let mut settings = BTreeMap::new();
    for line in config.lines().map(str::trim) {
        if let Some(header) = line.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')) {
            section = Some(header);
        } else if section == Some(name) && !line.starts_with(['#', ';']) {
            if let Some((key, value)) = line.split_once('=') {
                settings.insert(key.trim(), value.trim());
            }
        }
    }
    if settings.is_empty() {
        bail!("has no remote [{name}]");
    }
    if settings.get("type") != Some(&"s3") {
        bail!("[{name}] is not an S3 remote (type = s3)");
    }
    let setting = |key: &str| -> Result<String> {
        let value = settings.get(key).filter(|value| !value.is_empty());
        Ok((*value.with_context(|| format!("[{name}] has no {key}"))?).to_owned())
    };
    let endpoint = setting("endpoint")?;
    Ok(RcloneRemote {
        // rclone accepts a bare host and then uses https.
        endpoint: if endpoint.contains("://") { endpoint } else { format!("https://{endpoint}") },
        region: setting("region")?,
        access_key_id: setting("access_key_id")?,
        secret_access_key: setting("secret_access_key")?,
    })
}

/// A bucket in memory, for the tests of tools that read from one. It keeps the ranges it was
/// asked for, and can be told to stop answering.
#[derive(Default)]
pub struct MemoryBucket {
    objects: Mutex<BTreeMap<String, Vec<u8>>>,
    downloads: Mutex<Vec<(String, Range<u64>)>>,
    /// Downloads that still succeed before every one fails. None: all succeed.
    answered: Mutex<Option<usize>>,
}

impl MemoryBucket {
    pub fn new() -> Self {
        Self::default()
    }

    /// Stores `bytes` under `key`, in place of what was there.
    pub fn put(&self, key: &str, bytes: Vec<u8>) {
        self.objects.lock().expect("no holder panics").insert(key.to_owned(), bytes);
    }

    /// Every range downloaded so far, in order.
    pub fn downloads(&self) -> Vec<(String, Range<u64>)> {
        self.downloads.lock().expect("no holder panics").clone()
    }

    /// Lets `downloads` more downloads succeed and fails every one after them. None lets all
    /// succeed again.
    pub fn fail_after(&self, downloads: Option<usize>) {
        *self.answered.lock().expect("no holder panics") = downloads;
    }

    /// An ETag as a provider gives one: it changes when the content does.
    fn etag(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes)[..16].iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

impl ReadBucket for MemoryBucket {
    fn name(&self) -> &str {
        "memory"
    }

    fn list(&self, prefix: &str) -> Result<Vec<Listed>> {
        let objects = self.objects.lock().expect("no holder panics");
        let listed = objects.iter().filter(|(key, _)| key.starts_with(prefix)).map(|(key, bytes)| Listed {
            key: key.clone(),
            size: bytes.len() as u64,
            etag: Self::etag(bytes),
        });
        Ok(listed.collect())
    }

    fn get_range(&self, key: &str, etag: &str, range: Range<u64>) -> Result<Vec<u8>> {
        match self.answered.lock().expect("no holder panics").as_mut() {
            Some(0) => bail!("bucket memory: download of {key}: no answer"),
            Some(left) => *left -= 1,
            None => {}
        }
        let objects = self.objects.lock().expect("no holder panics");
        let bytes = objects
            .get(key)
            .with_context(|| format!("bucket memory: {key} is gone since it was listed: run again"))?;
        if Self::etag(bytes) != etag {
            bail!("bucket memory: {key} changed since it was listed: run again");
        }
        let part = bytes.get(range.start as usize..range.end as usize);
        let part = part.with_context(|| format!("bucket memory: {key} does not hold bytes {}..{}", range.start, range.end))?;
        self.downloads.lock().expect("no holder panics").push((key.to_owned(), range));
        Ok(part.to_vec())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::sync::{Arc, Mutex};

    const CONFIG: &str = "[other]\ntype = s3\nendpoint = https://elsewhere.example\nregion = de\naccess_key_id = OTHER\nsecret_access_key = other-secret\n\n\
        [ovhcloud-uk]\ntype = s3\nprovider = OVHcloud\n# a comment\nenv_auth = false\naccess_key_id = KEY\nsecret_access_key = SECRET\nregion = uk\nendpoint = s3.uk.io.cloud.ovh.net\n";

    #[test]
    fn reads_the_named_remote_of_an_rclone_configuration() {
        let remote = rclone_remote(CONFIG, "ovhcloud-uk").unwrap();
        // A bare host is reached over https, as rclone reaches it.
        assert_eq!(
            (
                remote.endpoint.as_str(),
                remote.region.as_str(),
                remote.access_key_id.as_str(),
                remote.secret_access_key.as_str()
            ),
            ("https://s3.uk.io.cloud.ovh.net", "uk", "KEY", "SECRET")
        );
    }

    #[test]
    fn says_what_an_rclone_configuration_lacks_without_quoting_the_key() {
        let error = |config: &str, name: &str| rclone_remote(config, name).err().expect("an error").to_string();
        assert_eq!(error(CONFIG, "missing"), "has no remote [missing]");
        let without_secret = CONFIG.replace("secret_access_key = SECRET\n", "");
        assert_eq!(error(&without_secret, "ovhcloud-uk"), "[ovhcloud-uk] has no secret_access_key");
        let drive = CONFIG.replace("type = s3\nprovider", "type = drive\nprovider");
        assert_eq!(error(&drive, "ovhcloud-uk"), "[ovhcloud-uk] is not an S3 remote (type = s3)");
        for message in [error(&without_secret, "ovhcloud-uk"), error(&drive, "ovhcloud-uk")] {
            assert!(!message.contains("KEY") && !message.contains("SECRET"), "{message}");
        }
    }

    #[test]
    fn refuses_a_remote_that_is_not_a_remote_and_a_bucket() {
        for remote in ["intake-archive-bucket", "ovhcloud-uk:", ":bucket", "ovhcloud-uk:bucket/packs"] {
            let error = open(remote, Some(Path::new("/nowhere/rclone.conf"))).err().expect("an error").to_string();
            assert!(error.contains("is not <rclone remote>:<bucket>"), "{remote}: {error}");
        }
    }

    #[test]
    fn a_request_is_sent_again_only_while_that_can_help() {
        let attempts = |outcomes: &[fn() -> Result<u32, Failure>]| {
            let mut made = 0;
            let result = retrying(3, Duration::ZERO, || {
                made += 1;
                outcomes[made - 1]()
            });
            (made, result.map_err(|error| error.to_string()))
        };
        let transient: fn() -> Result<u32, Failure> = || Err(Failure::Transient(anyhow!("no answer")));
        let fatal: fn() -> Result<u32, Failure> = || Err(Failure::Final(anyhow!("refused")));
        let fine: fn() -> Result<u32, Failure> = || Ok(7);

        assert_eq!(attempts(&[fine]), (1, Ok(7)));
        assert_eq!(attempts(&[transient, transient, fine]), (3, Ok(7)));
        // Three attempts, then the last failure is the run's.
        assert_eq!(attempts(&[transient, transient, transient, fine]), (3, Err("no answer".into())));
        // A refusal would be refused again.
        assert_eq!(attempts(&[fatal, fine]), (1, Err("refused".into())));
    }

    #[test]
    fn an_error_that_quotes_the_signed_url_is_not_repeated() {
        let quoting = "http: bad uri https://s3.example/b/k?X-Amz-Credential=AKIA&X-Amz-Signature=abc".to_owned();
        assert_eq!(without_signature(quoting), "the request failed");
        assert_eq!(without_signature("io: connection reset".into()), "io: connection reset");
    }

    /// A server on this machine that answers each request with the next of `answers` (status
    /// line, extra header lines, body) and keeps the request's first line and headers.
    fn serve(answers: Vec<(&'static str, &'static str, Vec<u8>)>) -> (String, Arc<Mutex<Vec<Vec<String>>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        std::thread::spawn(move || {
            for ((status, headers, body), connection) in answers.into_iter().zip(listener.incoming()) {
                let mut connection = connection.unwrap();
                let lines = BufReader::new(connection.try_clone().unwrap()).lines();
                let request: Vec<String> = lines.map_while(Result::ok).take_while(|line| !line.is_empty()).collect();
                seen.lock().unwrap().push(request);
                let head = format!("HTTP/1.1 {status}\r\n{headers}content-length: {}\r\nconnection: close\r\n\r\n", body.len());
                let _ = connection.write_all(head.as_bytes()).and_then(|_| connection.write_all(&body));
            }
        });
        (address, requests)
    }

    fn reader(address: &str) -> S3Reader {
        let mut reader = S3Reader::new(address, "uk", "bucket", "key", "secret").unwrap();
        reader.pause = Duration::ZERO;
        reader
    }

    /// A resolver that gives every host `address`, counts its lookups, and can be made to fail.
    #[derive(Debug)]
    struct Lookups {
        address: std::net::SocketAddr,
        made: std::sync::atomic::AtomicUsize,
        failing: std::sync::atomic::AtomicBool,
    }

    impl Lookups {
        fn to(address: &str) -> Self {
            Lookups {
                address: address.trim_start_matches("http://").parse().unwrap(),
                made: Default::default(),
                failing: Default::default(),
            }
        }

        fn made(&self) -> usize {
            self.made.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl Resolver for &'static Lookups {
        fn resolve(&self, _: &Uri, _: &Config, _: NextTimeout) -> Result<ResolvedSocketAddrs, ureq::Error> {
            self.made.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.failing.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(ureq::Error::HostNotFound);
            }
            let mut addresses = self.empty();
            addresses.push(self.address);
            Ok(addresses)
        }
    }

    #[test]
    fn the_providers_address_is_looked_up_once_for_a_run_of_requests() {
        let answer = || ("206 Partial Content", "", b"cdef".to_vec());
        let (address, _) = serve(vec![answer(), answer(), answer()]);
        // A host only this resolver knows: the requests arrive only if the agent asks it.
        let lookups: &'static Lookups = Box::leak(Box::new(Lookups::to(&address)));
        let port = lookups.address.port();
        let mut reader = S3Reader::new(&format!("http://archive.invalid:{port}"), "uk", "bucket", "key", "secret").unwrap();
        reader.agent = agent(KeptAddress::new(lookups, ADDRESS_KEPT));

        for _ in 0..3 {
            assert_eq!(reader.get_range("packs/a.pack", "abc123", 2..6).unwrap(), b"cdef");
        }

        assert_eq!(lookups.made(), 1);
    }

    #[test]
    fn a_kept_address_is_looked_up_again_once_old_and_serves_when_that_lookup_fails() {
        let lookups: &'static Lookups = Box::leak(Box::new(Lookups::to("192.0.2.1:443")));
        let resolve = |kept: &KeptAddress<&'static Lookups>, uri: &str| {
            kept.resolve(&uri.parse().unwrap(), &Config::default(), NextTimeout::default())
                .map(|addresses| addresses.to_vec())
        };
        let found = vec![lookups.address];

        // Kept for no time at all: every request looks it up.
        let kept = KeptAddress::new(lookups, Duration::ZERO);
        assert_eq!(resolve(&kept, "https://s3.example/a").unwrap(), found);
        assert_eq!(resolve(&kept, "https://s3.example/b").unwrap(), found);
        assert_eq!(lookups.made(), 2);

        lookups.failing.store(true, std::sync::atomic::Ordering::SeqCst);
        // The old address still opens a connection; a host never looked up has none.
        assert_eq!(resolve(&kept, "https://s3.example/c").unwrap(), found);
        assert!(resolve(&kept, "https://other.example/a").is_err());
        assert_eq!(lookups.made(), 4);
    }

    #[test]
    fn downloads_a_range_of_the_object_with_the_listed_etag_and_tries_again_after_a_server_error() {
        let (address, requests) = serve(vec![
            ("503 Slow Down", "", b"<Error><Code>SlowDown</Code></Error>".to_vec()),
            ("206 Partial Content", "", b"cdef".to_vec()),
        ]);

        let bytes = reader(&address).get_range("packs/a.pack", "abc123", 2..6).unwrap();

        assert_eq!(bytes, b"cdef");
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        let sent = format!("{}\n", requests[1].join("\n").to_lowercase());
        assert!(sent.starts_with("get /bucket/packs/a.pack?"), "{sent}");
        // The last byte is named, not the one after it; the ETag is quoted.
        assert!(sent.contains("\nrange: bytes=2-5\n"), "{sent}");
        assert!(sent.contains("\nif-match: \"abc123\"\n"), "{sent}");
    }

    #[test]
    fn a_pack_that_changed_or_is_gone_since_it_was_listed_is_an_error_that_is_not_tried_again() {
        for (status, said) in [
            ("412 Precondition Failed", "changed since it was listed"),
            ("404 Not Found", "is gone since it was listed"),
        ] {
            let (address, requests) = serve(vec![(status, "", Vec::new()), ("206 Partial Content", "", b"cdef".to_vec())]);
            let error = reader(&address).get_range("packs/a.pack", "abc123", 2..6).unwrap_err().to_string();
            assert!(error.contains(said), "{error}");
            assert_eq!(requests.lock().unwrap().len(), 1, "{status}");
        }
    }

    #[test]
    fn fewer_bytes_than_the_range_are_an_error() {
        let (address, _) = serve(vec![("206 Partial Content", "", b"cd".to_vec())]);
        let error = reader(&address).get_range("packs/a.pack", "abc123", 2..6).unwrap_err().to_string();
        assert!(error.contains("returned 2 bytes"), "{error}");
    }

    #[test]
    fn a_listing_follows_every_page() {
        let page = |keys: &[&str], next: Option<&str>| {
            let objects: String = keys
                .iter()
                .map(|key| format!("<Contents><Key>{key}</Key><Size>7</Size><ETag>&quot;e-{key}&quot;</ETag><LastModified>2026-12-01T00:00:00.000Z</LastModified></Contents>"))
                .collect();
            let next = next.map_or(String::new(), |token| format!("<NextContinuationToken>{token}</NextContinuationToken>"));
            let truncated = !next.is_empty();
            format!("<?xml version=\"1.0\"?><ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>bucket</Name><Prefix>packs/</Prefix><KeyCount>{}</KeyCount><MaxKeys>1000</MaxKeys><IsTruncated>{truncated}</IsTruncated>{objects}{next}</ListBucketResult>", keys.len()).into_bytes()
        };
        let (address, requests) = serve(vec![
            ("200 OK", "", page(&["packs/a.pack", "packs/b.pack"], Some("more"))),
            ("200 OK", "", page(&["packs/c.pack"], None)),
        ]);

        let listed = reader(&address).list(PACKS).unwrap();

        let keys: Vec<(&str, u64, &str)> = listed.iter().map(|object| (object.key.as_str(), object.size, object.etag.as_str())).collect();
        assert_eq!(
            keys,
            [
                ("packs/a.pack", 7, "e-packs/a.pack"),
                ("packs/b.pack", 7, "e-packs/b.pack"),
                ("packs/c.pack", 7, "e-packs/c.pack")
            ]
        );
        let requests = requests.lock().unwrap();
        assert!(
            requests[0][0].contains("prefix=packs%2F") && !requests[0][0].contains("continuation-token"),
            "{}",
            requests[0][0]
        );
        assert!(requests[1][0].contains("continuation-token=more"), "{}", requests[1][0]);
    }

    // ---- Against the provider: these only list and download ----

    /// The bucket TRACE_PACK_TEST_REMOTE names, as `<rclone remote>:<bucket>`, with the key the
    /// rclone configuration has for it.
    pub(crate) fn provider() -> S3Reader {
        let remote = std::env::var("TRACE_PACK_TEST_REMOTE").expect("TRACE_PACK_TEST_REMOTE names <rclone remote>:<bucket>");
        open(&remote, None).unwrap()
    }

    #[test]
    #[ignore = "reads a real bucket: set TRACE_PACK_TEST_REMOTE to <rclone remote>:<bucket>"]
    fn provider_lists_past_one_page_and_refuses_a_range_of_an_object_that_changed() {
        let bucket = provider();
        let listed = bucket.list(PACKS).unwrap();
        // A page holds 1,000 keys, and the archive more packs than that.
        assert!(listed.len() > 1000, "{} objects", listed.len());
        let keys: std::collections::HashSet<&str> = listed.iter().map(|object| object.key.as_str()).collect();
        assert_eq!(keys.len(), listed.len());

        let pack = listed
            .iter()
            .filter(|object| object.key.ends_with(".pack"))
            .min_by_key(|object| object.size)
            .unwrap();
        let end = pack.size - 24..pack.size;
        // A pack ends in its trailer, a skippable frame of 16 bytes (FORMAT.md).
        let trailer = bucket.get_range(&pack.key, &pack.etag, end.clone()).unwrap();
        assert_eq!(trailer[..8], [0x51, 0x2A, 0x4D, 0x18, 16, 0, 0, 0]);
        // Under another ETag the pack counts as changed, and nothing of it is downloaded.
        let error = bucket.get_range(&pack.key, "0123456789abcdef0123456789abcdef", end).unwrap_err().to_string();
        assert!(error.contains("changed since it was listed"), "{error}");
    }
}
