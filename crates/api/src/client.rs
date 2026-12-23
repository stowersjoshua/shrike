//! Sends requests for real.

use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant};

use reqwest::header::{
    AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, DATE, HeaderMap, HeaderName, HeaderValue,
    LOCATION, RETRY_AFTER,
};
use reqwest::{RequestBuilder, Response, Url};
use tokio::fs::{self, File};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;
use tokio_util::io::ReaderStream;

use crate::http::{BASE_PATH, Body, HttpRequest, Method};
use crate::{HttpResponse, NetError, Reply, Request};

/// How many hops a download may take before it is refused.
const MAX_REDIRECTS: usize = 5;

/// The slowest upload that is still waited for, in bytes per second.
const SLOWEST_UPLOAD: u64 = 16 * 1024;

/// An access token. `Debug` hides the value, and there is no `Display`.
#[derive(Clone, PartialEq, Eq)]
pub struct Token(String);

impl Token {
    /// Spaces and line breaks around the token, a common result of copying it, are removed.
    pub fn new(token: &str) -> Self {
        Self(token.trim().to_owned())
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(hidden)")
    }
}

/// The server of one account, which depends on where Wrike stores its data.
///
/// Can be read from a name (`app-eu.wrike.com`) or from any address copied from the browser. Only
/// `https` and names under `wrike.com` are accepted, so that the token cannot be sent elsewhere.
/// The exception is `http` to a loopback address, for the simulator.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Host(Url);

impl Host {
    /// Without scheme, as Wrike writes it.
    pub fn name(&self) -> &str {
        self.0.host_str().unwrap_or_default()
    }

    fn is_loopback(&self) -> bool {
        self.0.scheme() == "http"
    }

    /// Whether a request may go to `url`, given that this is the account's host.
    fn allows(&self, url: &Url) -> bool {
        is_wrike(url) || (self.is_loopback() && is_loopback(url))
    }

    fn url(&self, http: &HttpRequest) -> Result<Url, NetError> {
        let mut address =
            format!("{}{BASE_PATH}{}", self.0.origin().ascii_serialization(), http.path);
        if !http.query.is_empty() {
            address.push('?');
            address.push_str(&http.query);
        }
        Url::parse(&address)
            .map_err(|_| NetError::Invalid { reason: "the address is malformed".into() })
    }
}

impl FromStr for Host {
    type Err = SetupError;

    fn from_str(text: &str) -> Result<Self, SetupError> {
        let text = text.trim();
        let address =
            if text.contains("://") { text.to_owned() } else { format!("https://{text}") };
        match Url::parse(&address) {
            Ok(mut url) if is_wrike(&url) || is_loopback(&url) => {
                // Only the server counts, so two addresses of one account are equal.
                url.set_path("");
                url.set_query(None);
                url.set_fragment(None);
                Ok(Self(url))
            }
            _ => Err(SetupError::Host),
        }
    }
}

fn has_no_login(url: &Url) -> bool {
    url.username().is_empty() && url.password().is_none()
}

fn is_wrike(url: &Url) -> bool {
    // `port` is `None` for the standard port of the scheme.
    url.scheme() == "https"
        && url.port().is_none()
        && has_no_login(url)
        && url.host_str().is_some_and(|host| host == "wrike.com" || host.ends_with(".wrike.com"))
}

/// Addresses only: a name such as `localhost` could be made to point elsewhere.
fn is_loopback(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default().trim_matches(['[', ']']);
    url.scheme() == "http"
        && has_no_login(url)
        && host.parse::<IpAddr>().is_ok_and(|address| address.is_loopback())
}

/// Why a [`Client`] cannot be made.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SetupError {
    #[error("this is not a Wrike address; use the one your browser shows, like www.wrike.com")]
    Host,
    #[error("the token contains characters that no token has; copy it again")]
    Token,
    #[error("secure connections are not available: {0}")]
    Tls(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timeouts {
    /// Until a connection is open.
    pub connect: Duration,
    /// For a whole request. Uploads get more time, depending on their size.
    pub request: Duration,
    /// For a download, the longest time without any progress.
    pub stall: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(10),
            // A page of 1000 tasks with all fields can take Wrike a while.
            request: Duration::from_secs(60),
            stall: Duration::from_secs(30),
        }
    }
}

/// How much of a download is here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    /// Bytes.
    pub done: u64,
    /// `None` if the server did not say.
    pub total: Option<u64>,
}

/// Sends requests to one account. Cheap to clone; clones share connections.
///
/// It sends each request once: no retries, no rate limit. The engine decides those. It logs the
/// kind of request, the status and the time, never the token, ids, parameters or content.
#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    host: Host,
    authorization: HeaderValue,
    timeouts: Timeouts,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client").field("host", &self.host.name()).finish_non_exhaustive()
    }
}

impl Client {
    pub fn new(host: Host, token: &Token, timeouts: Timeouts) -> Result<Self, SetupError> {
        if token.0.is_empty() {
            return Err(SetupError::Token);
        }
        let mut authorization =
            HeaderValue::from_str(&format!("bearer {}", token.0)).map_err(|_| SetupError::Token)?;
        authorization.set_sensitive(true);

        let mut http = reqwest::Client::builder()
            // Followed by hand where needed, because the token must not go along.
            .redirect(reqwest::redirect::Policy::none())
            .https_only(!host.is_loopback())
            .connect_timeout(timeouts.connect);
        if host.is_loopback() {
            // A proxy would see the token, as this connection is not encrypted.
            http = http.no_proxy();
        }
        let http = http.build().map_err(|error| SetupError::Tls(describe(error)))?;
        Ok(Self { http, host, authorization, timeouts })
    }

    /// Sends one request and waits for the answer.
    pub async fn send(&self, request: &Request) -> Result<Reply, NetError> {
        self.send_and_tell(request, &|_| {}).await
    }

    /// Like [`Self::send`]. For a download, `tell` hears when the content begins and then after
    /// each part of it that was written, so it should be quick. For anything else it hears nothing.
    pub async fn send_and_tell(
        &self,
        request: &Request,
        tell: &(dyn Fn(Progress) + Send + Sync),
    ) -> Result<Reply, NetError> {
        let http = request.to_http()?;
        let started = Instant::now();
        let result = match &http.save_to {
            Some(save_to) => self.download(request, &http, save_to, tell).await,
            None => self.exchange(request, &http).await,
        };
        let (method, endpoint) = (http.method.as_str(), http.endpoint());
        let elapsed = started.elapsed();
        match &result {
            Ok(_) => tracing::debug!(method, endpoint, ?elapsed, "request succeeded"),
            Err(NetError::Status { code, .. }) => {
                tracing::debug!(method, endpoint, ?elapsed, code, "request refused");
            }
            Err(NetError::NotSent { reason }) => {
                tracing::debug!(method, endpoint, ?elapsed, reason, "request not sent");
            }
            Err(NetError::Ambiguous { reason } | NetError::Invalid { reason }) => {
                tracing::debug!(method, endpoint, ?elapsed, reason, "request failed");
            }
        }
        result
    }

    /// With the token, so `url` must be on the account's own host.
    fn builder(&self, method: Method, url: Url) -> RequestBuilder {
        let method = match method {
            Method::Get => reqwest::Method::GET,
            Method::Post => reqwest::Method::POST,
            Method::Put => reqwest::Method::PUT,
            Method::Delete => reqwest::Method::DELETE,
        };
        self.http.request(method, url).header(AUTHORIZATION, self.authorization.clone())
    }

    async fn exchange(&self, request: &Request, http: &HttpRequest) -> Result<Reply, NetError> {
        let mut builder = self.builder(http.method, self.host.url(http)?);
        let mut limit = self.timeouts.request;
        match &http.body {
            Body::Empty => {}
            Body::Form(form) => {
                builder = builder
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(form.clone());
            }
            Body::File { name, source } => {
                let (file, size) = open(source).await?;
                limit += Duration::from_secs(size / SLOWEST_UPLOAD);
                // Exactly as many bytes as announced, even if the file grows meanwhile.
                let content = reqwest::Body::wrap_stream(ReaderStream::new(file.take(size)));
                builder = builder
                    .header(CONTENT_TYPE, "application/octet-stream")
                    .header(CONTENT_LENGTH, size)
                    .header("X-Requested-With", "XMLHttpRequest")
                    .header("X-File-Name", Body::file_name_header(name))
                    .body(content);
            }
        }
        let response = builder.timeout(limit).send().await.map_err(classify)?;
        read(request, response).await
    }

    async fn download(
        &self,
        request: &Request,
        http: &HttpRequest,
        save_to: &Path,
        tell: &(dyn Fn(Progress) + Send + Sync),
    ) -> Result<Reply, NetError> {
        let stall = self.timeouts.stall;
        let mut url = self.host.url(http)?;
        let mut builder = self.builder(http.method, url.clone());
        for _ in 0..=MAX_REDIRECTS {
            let response = within(stall, builder.send()).await?;
            if !response.status().is_redirection() {
                if !response.status().is_success() {
                    return within_all(stall, read(request, response)).await;
                }
                return self.save(response, save_to, tell).await;
            }
            let target = header(response.headers(), &LOCATION).and_then(|to| url.join(to).ok());
            url = match target {
                Some(target) if self.host.allows(&target) => target,
                _ => return Err(refused(&response, "it points to a place outside wrike.com")),
            };
            // Without the token, even on the same host: such links are valid by themselves.
            builder = self.http.get(url.clone());
        }
        Err(NetError::Ambiguous { reason: "too many redirects".into() })
    }

    /// Writes next to the target first, so that a broken download never looks complete.
    async fn save(
        &self,
        response: Response,
        save_to: &Path,
        tell: &(dyn Fn(Progress) + Send + Sync),
    ) -> Result<Reply, NetError> {
        let mut part = OsString::from(save_to);
        part.push(".part");
        let part = PathBuf::from(part);
        let result = async {
            let size = self.write(response, &part, tell).await?;
            fs::rename(&part, save_to).await.map_err(not_saved)?;
            Ok(Reply::Saved { size })
        }
        .await;
        if result.is_err() {
            // The original error matters more than a leftover file.
            let _ = fs::remove_file(&part).await;
        }
        result
    }

    async fn write(
        &self,
        mut response: Response,
        part: &Path,
        tell: &(dyn Fn(Progress) + Send + Sync),
    ) -> Result<u64, NetError> {
        let mut options = File::options();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(part).await.map_err(not_saved)?;
        let (mut size, total) = (0, response.content_length());
        tell(Progress { done: 0, total });
        while let Some(chunk) = within(self.timeouts.stall, response.chunk()).await? {
            file.write_all(&chunk).await.map_err(not_saved)?;
            size += chunk.len() as u64;
            tell(Progress { done: size, total });
        }
        file.sync_all().await.map_err(not_saved)?;
        Ok(size)
    }
}

async fn open(source: &Path) -> Result<(File, u64), NetError> {
    let invalid = |error: std::io::Error| NetError::Invalid {
        reason: format!("the file to attach cannot be read: {error}"),
    };
    let file = File::open(source).await.map_err(invalid)?;
    let metadata = file.metadata().await.map_err(invalid)?;
    if !metadata.is_file() {
        return Err(NetError::Invalid { reason: "only files can be attached".into() });
    }
    Ok((file, metadata.len()))
}

async fn read(request: &Request, response: Response) -> Result<Reply, NetError> {
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let body = match response.bytes().await {
        Ok(body) => body,
        // The status alone already tells what happened.
        Err(_) if !(200..300).contains(&status) => Default::default(),
        // Even if this looks like a connection problem, the request was sent.
        Err(error) => return Err(NetError::Ambiguous { reason: describe(error) }),
    };
    request.read_response(HttpResponse {
        status,
        retry_after: header(&headers, &RETRY_AFTER),
        date: header(&headers, &DATE),
        body: &body,
    })
}

fn header<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn refused(response: &Response, why: &str) -> NetError {
    NetError::Status {
        code: response.status().as_u16(),
        error: None,
        description: format!("the redirect was not followed: {why}"),
        retry_after: None,
    }
}

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, reqwest::Error>>,
) -> Result<T, NetError> {
    within_all(limit, async { work.await.map_err(classify) }).await
}

async fn within_all<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, NetError>>,
) -> Result<T, NetError> {
    let stalled = || NetError::Ambiguous { reason: "the download stalled".into() };
    timeout(limit, work).await.unwrap_or_else(|_| Err(stalled()))
}

fn not_saved(error: std::io::Error) -> NetError {
    NetError::Ambiguous { reason: format!("the download could not be saved: {error}") }
}

fn classify(error: reqwest::Error) -> NetError {
    if error.is_builder() {
        NetError::Invalid { reason: describe(error) }
    } else if error.is_connect() {
        // Only errors before the connection was usable: name lookup, refusal, encryption.
        NetError::NotSent { reason: describe(error) }
    } else {
        NetError::Ambiguous { reason: describe(error) }
    }
}

/// The error with its causes, without the address, which contains ids and parameters.
fn describe(error: reqwest::Error) -> String {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        text = format!("{text}: {error}");
        cause = error.source();
    }
    text
}
