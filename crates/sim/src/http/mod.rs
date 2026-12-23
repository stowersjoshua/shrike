//! The fake Wrike behind a real address, for running the real program without an account.
//!
//! It understands what [`Request::from_http`] does: every endpoint that [`api::Request`] can express.
//! Unknown parameters are refused, so that spelling mistakes do not go unnoticed. The clock is the
//! real one.
//!
//! Faults look as they would from outside: a request that was "not sent" or whose answer got lost
//! ends with a closed connection, which a client cannot tell apart.

mod encode;
mod slow;

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use api::http::{BASE_PATH, Body, DecodeError, HttpRequest, Method};
use api::{ErrorCode, NetError, Reply, Request, wire};
use http_body_util::{BodyExt, Either, Full, Limited};
use hyper::body::{Bytes, Incoming};
use hyper::header::{AUTHORIZATION, CONTENT_TYPE, HeaderName, RETRY_AFTER};
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use jiff::Timestamp;
use percent_encoding::percent_decode_str;
use tokio::sync::oneshot;

use self::slow::Slow;
use crate::world::{invalid, refuse};
use crate::{Files, Sim};

/// Larger uploads are refused.
const LARGEST_BODY: usize = 64 * 1024 * 1024;

/// The address in the links that [`Request::GetAttachmentUrl`] returns.
const STORAGE: &str = "https://storage.wrike.example/attachments/";

#[derive(Clone, Debug)]
pub struct Options {
    /// 0 takes any free port, see [`Server::address`].
    pub port: u16,
    /// The only token that is accepted. Invent one.
    pub token: String,
    /// How long every answer takes, unless a fault makes it slow.
    pub latency: Duration,
}

impl Default for Options {
    fn default() -> Self {
        Self { port: 0, token: "sim-token".into(), latency: Duration::ZERO }
    }
}

/// A running server. It listens only on this machine and stops when it is dropped.
#[derive(Debug)]
pub struct Server {
    address: SocketAddr,
    sim: Arc<Mutex<Sim>>,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn start(mut sim: Sim, options: Options) -> io::Result<Self> {
        sim.quirks().answer_time = options.latency;
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, options.port))?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
        let sim = Arc::new(Mutex::new(sim));
        let (stop, stopped) = oneshot::channel();
        let shared = Arc::new(Shared { sim: sim.clone(), token: options.token, address });
        let thread = std::thread::Builder::new().name("sim-http".into()).spawn(move || {
            runtime.block_on(async {
                tokio::select! {
                    () = listen(listener, shared) => {}
                    _ = stopped => {}
                }
            });
        })?;
        Ok(Self { address, sim, stop: Some(stop), thread: Some(thread) })
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// What to use instead of `https://www.wrike.com`, such as `http://127.0.0.1:8765`.
    pub fn url(&self) -> String {
        format!("http://{}", self.address)
    }

    /// The simulator itself, to script faults, act as another user or look at the log. Requests
    /// wait until this is dropped.
    pub fn sim(&self) -> MutexGuard<'_, Sim> {
        let mut sim = lock(&self.sim);
        sim.advance_to(now());
        sim
    }

    /// Returns only if the server ends by itself.
    pub fn wait(mut self) {
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Shared {
    sim: Arc<Mutex<Sim>>,
    token: String,
    address: SocketAddr,
}

/// Over HTTP the simulator runs in real time, because a person or the real application uses it.
#[expect(clippy::disallowed_methods, reason = "nobody else could move the clock of a server")]
fn now() -> Timestamp {
    Timestamp::now()
}

/// A panic in a test that held the lock does not make the simulator useless.
fn lock(sim: &Mutex<Sim>) -> MutexGuard<'_, Sim> {
    sim.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn listen(listener: std::net::TcpListener, shared: Arc<Shared>) {
    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            // For example too many open files. Do not spin while waiting for better times.
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let shared = shared.clone();
        tokio::spawn(async move {
            let service = service_fn(|request| respond(&shared, request));
            let connection = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(stream), service);
            // An error here is a client that left, or a fault that we made ourselves.
            let _ = connection.await;
        });
    }
}

type Response = hyper::Response<Either<Full<Bytes>, Slow>>;

/// An error closes the connection without any answer.
async fn respond(
    shared: &Shared,
    request: hyper::Request<Incoming>,
) -> Result<Response, io::Error> {
    let (head, body) = request.into_parts();
    let Ok(body) = Limited::new(body, LARGEST_BODY).collect().await else {
        return Ok(error_page(413));
    };
    let body = body.to_bytes();
    let path = head.uri.path();
    if let Some(id) = path.strip_prefix("/storage/") {
        // These links are public, so a client must open them without its token.
        let file =
            lock(&shared.sim).world().attachment_bytes(&id.into()).map(Bytes::copy_from_slice);
        return Ok(
            file.map_or_else(|| error_page(404), |file| bytes("application/octet-stream", file))
        );
    }
    let Some(path) = path.strip_prefix(BASE_PATH) else { return Ok(error_page(404)) };
    let header = |name: HeaderName| head.headers.get(name).and_then(|value| value.to_str().ok());
    let token = header(AUTHORIZATION).and_then(|value| value.split_once(' '));
    let is_known = token.is_some_and(|(kind, token)| {
        kind.eq_ignore_ascii_case("bearer") && token.trim() == shared.token
    });
    if !is_known {
        let text = "Access token is unknown or invalid";
        return Ok(refusal(&refuse(401, ErrorCode::NotAuthorized, text)));
    }
    let http = HttpRequest {
        method: match head.method.as_str() {
            "GET" => Method::Get,
            "POST" => Method::Post,
            "PUT" => Method::Put,
            "DELETE" => Method::Delete,
            _ => return Ok(error_page(405)),
        },
        path: path.into(),
        query: head.uri.query().unwrap_or_default().into(),
        // The bytes travel with the messages, so the paths of files do not matter.
        body: match header(HeaderName::from_static("x-file-name")) {
            Some(name) => Body::File {
                name: percent_decode_str(name).decode_utf8_lossy().into_owned(),
                source: PathBuf::new(),
            },
            None if body.is_empty() => Body::Empty,
            None => Body::Form(String::from_utf8_lossy(&body).into_owned()),
        },
        save_to: Some(PathBuf::new()),
    };
    let request = match Request::from_http(&http) {
        Ok(request) => request,
        Err(DecodeError::UnknownMethod) => {
            let text = "Requested method not found";
            return Ok(refusal(&refuse(404, ErrorCode::MethodNotFound, text)));
        }
        Err(DecodeError::InvalidParameter(text)) => return Ok(refusal(&invalid(&text))),
    };
    let mut files = InMemory { body, saved: None };
    let (answer, pause) = {
        let mut sim = lock(&shared.sim);
        sim.advance_to(now());
        (sim.exchange(&request, &mut files), sim.quirks().download_pause)
    };
    let reply = match answer.result {
        Err(NetError::NotSent { .. } | NetError::Ambiguous { .. }) => {
            return Err(io::Error::other("a simulated fault"));
        }
        other => other,
    };
    if !answer.took.is_zero() {
        tokio::time::sleep(answer.took).await;
    }
    Ok(match reply {
        Ok(reply) => success(shared, &request, reply, files.saved, pause),
        Err(error) => refusal(&error),
    })
}

fn success(
    shared: &Shared,
    request: &Request,
    mut reply: Reply,
    saved: Option<Vec<u8>>,
    pause: Duration,
) -> Response {
    if let Reply::AttachmentUrls(links) = &mut reply {
        for link in links {
            link.url = link.url.replace(STORAGE, &format!("http://{}/storage/", shared.address));
        }
    }
    match encode::encode(request, reply) {
        Some(Ok(json)) => bytes("application/json;charset=utf-8", json.into()),
        Some(Err(_)) => error_page(500),
        None => {
            let content = Bytes::from(saved.unwrap_or_default());
            let whole = bytes("application/octet-stream", content.clone());
            if pause.is_zero() {
                return whole;
            }
            whole.map(|_| Either::Right(Slow::new(content, pause)))
        }
    }
}

fn bytes(content_type: &'static str, body: Bytes) -> Response {
    let mut response = Response::new(Either::Left(Full::new(body)));
    let content_type = hyper::header::HeaderValue::from_static(content_type);
    response.headers_mut().insert(CONTENT_TYPE, content_type);
    response
}

fn with_code(mut response: Response, code: u16) -> Response {
    let code = hyper::StatusCode::from_u16(code);
    *response.status_mut() = code.unwrap_or(hyper::StatusCode::INTERNAL_SERVER_ERROR);
    response
}

/// What a proxy in front of Wrike sends.
fn error_page(code: u16) -> Response {
    let page =
        format!("<html><head><title>{code}</title></head><body><h1>{code}</h1></body></html>");
    with_code(bytes("text/html", page.into()), code)
}

fn refusal(error: &NetError) -> Response {
    let NetError::Status { code, error: Some(error), description, retry_after } = error else {
        let code = if let NetError::Status { code, .. } = error { *code } else { 400 };
        return error_page(code);
    };
    let body = wire::ErrorBody { error: error.clone(), error_description: description.clone() };
    let json = serde_json::to_vec(&body).unwrap_or_default();
    let mut response = with_code(bytes("application/json;charset=utf-8", json.into()), *code);
    if let Some(wait) = retry_after {
        response.headers_mut().insert(RETRY_AFTER, wait.as_secs().into());
    }
    response
}

/// Bytes that travel with the HTTP messages instead of through files.
struct InMemory {
    body: Bytes,
    saved: Option<Vec<u8>>,
}

impl Files for InMemory {
    fn read(&mut self, _: &Path) -> io::Result<Vec<u8>> {
        Ok(self.body.to_vec())
    }

    fn save(&mut self, _: &Path, bytes: &[u8]) -> io::Result<()> {
        self.saved = Some(bytes.to_vec());
        Ok(())
    }
}
