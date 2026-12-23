//! The real transport against a scripted server on this machine. Nothing leaves the computer.

#![expect(clippy::unwrap_used, reason = "a failed unwrap is a failed test")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use api::request::*;
use api::{
    Client, ErrorCode, Host, NetError, Progress, Reply, Request, SetupError, Timeouts, Token,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

const TOKEN: &str = "invented-token";

/// What the server does with one connection.
enum Script {
    Answer(String),
    /// Close without an answer.
    HangUp,
    /// Keep the connection open and say nothing more.
    Stall(String),
}

fn answer(status: &str, headers: &str, body: &str) -> Script {
    let length = body.len();
    Script::Answer(format!(
        "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {length}\r\n{headers}\r\n{body}"
    ))
}

/// Serves one connection per script and returns what it received.
async fn serve(scripts: Vec<Script>) -> (String, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut received = Vec::new();
        for script in scripts {
            let (mut stream, _) = listener.accept().await.unwrap();
            received.push(receive(&mut stream).await);
            match script {
                Script::Answer(text) => stream.write_all(text.as_bytes()).await.unwrap(),
                Script::HangUp => {}
                Script::Stall(text) => {
                    stream.write_all(text.as_bytes()).await.unwrap();
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
        }
        received
    });
    (address, server)
}

async fn receive(stream: &mut TcpStream) -> String {
    let mut received = Vec::new();
    loop {
        let text = String::from_utf8_lossy(&received).into_owned();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = header(head, "content-length").map_or(0, |n| n.parse().unwrap());
            if body.len() >= length {
                return text;
            }
        }
        if stream.read_buf(&mut received).await.unwrap() == 0 {
            return text;
        }
    }
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    let mut lines = head.lines().filter_map(|line| line.split_once(": "));
    lines.find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value)
}

fn client(address: &str) -> Client {
    let timeouts = Timeouts {
        connect: Duration::from_secs(2),
        request: Duration::from_millis(400),
        stall: Duration::from_millis(400),
    };
    Client::new(address.parse().unwrap(), &Token::new(TOKEN), timeouts).unwrap()
}

fn rename() -> Request {
    let change = TaskChange { title: Some("Private & title".into()), ..Default::default() };
    Request::UpdateTask { id: "T1".into(), change }
}

fn download(save_to: &Path) -> Request {
    Request::DownloadAttachment { id: "A1".into(), save_to: save_to.into() }
}

fn files(folder: &Path) -> Vec<PathBuf> {
    folder.read_dir().unwrap().map(|entry| entry.unwrap().path()).collect()
}

#[tokio::test]
async fn a_write_sends_a_form_and_reads_the_answer() {
    let body = r#"{"kind":"tasks","data":[{"id":"T1","title":"Private & title"}]}"#;
    let (address, server) = serve(vec![answer("200 OK", "", body)]).await;
    let Ok(Reply::Tasks(page)) = client(&address).send(&rename()).await else { panic!("refused") };
    assert_eq!(page.items[0].title.as_deref(), Some("Private & title"));

    let received = server.await.unwrap().remove(0);
    let (head, body) = received.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("PUT /api/v4/tasks/T1 HTTP/1.1\r\n"), "{head}");
    assert_eq!(header(head, "authorization"), Some("bearer invented-token"));
    assert_eq!(header(head, "content-type"), Some("application/x-www-form-urlencoded"));
    assert_eq!(body, "title=Private%20%26%20title");
}

#[tokio::test]
async fn a_read_puts_parameters_in_the_address() {
    let (address, server) = serve(vec![answer("200 OK", "", r#"{"data":[]}"#)]).await;
    let request = Request::GetTasks {
        ids: vec!["T1".into(), "T=2".into()],
        fields: vec![TaskField::Finance],
    };
    client(&address).send(&request).await.unwrap();
    let received = server.await.unwrap().remove(0);
    assert!(
        received.starts_with("GET /api/v4/tasks/T1,T%3D2?fields=%5B%22finance%22%5D HTTP/1.1\r\n"),
        "{received}"
    );
}

#[tokio::test]
async fn throttling_carries_the_waiting_time() {
    let body = r#"{"error":"too_many_requests","errorDescription":"Slow down"}"#;
    let script = answer("429 Too Many Requests", "Retry-After: 7\r\n", body);
    let (address, _server) = serve(vec![script]).await;
    let error = client(&address).send(&Request::ListColors).await.unwrap_err();
    assert_eq!(
        error,
        NetError::Status {
            code: 429,
            error: Some(ErrorCode::TooManyRequests),
            description: "Slow down".into(),
            retry_after: Some(Duration::from_secs(7)),
        }
    );
}

#[tokio::test]
async fn failures_are_told_apart() {
    // Nobody listens on a port that was just released.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let error = client(&address).send(&rename()).await.unwrap_err();
    assert!(matches!(error, NetError::NotSent { .. }), "{error:?}");

    let cut_off = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{";
    let scripts = [
        Script::HangUp,
        Script::Stall(String::new()),
        Script::Stall(cut_off.into()),
        Script::Answer(cut_off.into()),
    ];
    for script in scripts {
        let (address, _server) = serve(vec![script]).await;
        let error = client(&address).send(&rename()).await.unwrap_err();
        assert!(matches!(error, NetError::Ambiguous { .. }), "{error:?}");
        assert!(!format!("{error} {error:?}").contains("T1"), "{error:?}");
    }
}

#[tokio::test]
async fn an_unusable_request_is_never_sent() {
    let request = Request::DeleteTask { id: "".into() };
    let error = client("http://127.0.0.1:9").send(&request).await.unwrap_err();
    assert!(matches!(error, NetError::Invalid { .. }), "{error:?}");
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let (address, server) = serve(vec![answer("302 Found", "Location: /elsewhere\r\n", "")]).await;
    let error = client(&address).send(&rename()).await.unwrap_err();
    assert!(matches!(error, NetError::Status { code: 302, .. }), "{error:?}");
    assert_eq!(server.await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_download_follows_redirects_without_the_token() {
    let folder = tempfile::tempdir().unwrap();
    let target = folder.path().join("plan.txt");
    let (storage, stored) = serve(vec![answer("200 OK", "", "the plan")]).await;
    let location = format!("Location: {storage}/file?signature=1\r\n");
    let (address, server) = serve(vec![answer("302 Found", &location, "")]).await;

    let reply = client(&address).send(&download(&target)).await;
    assert_eq!(reply, Ok(Reply::Saved { size: 8 }));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "the plan");
    assert_eq!(files(folder.path()), [target]);

    let first = server.await.unwrap().remove(0);
    assert!(first.starts_with("GET /api/v4/attachments/A1/download HTTP/1.1\r\n"));
    assert_eq!(header(&first, "authorization"), Some("bearer invented-token"));
    let second = stored.await.unwrap().remove(0);
    assert!(second.starts_with("GET /file?signature=1 HTTP/1.1\r\n"));
    assert!(!second.contains(TOKEN), "{second}");
    assert_eq!(header(&second, "authorization"), None);
}

#[tokio::test]
async fn a_download_tells_how_far_it_is() {
    let folder = tempfile::tempdir().unwrap();
    let target = folder.path().join("plan.txt");
    let plan = "a line of the plan\n".repeat(20_000);
    let size = plan.len() as u64;
    // Without a length, the end of the connection is the end of the file.
    let unknown = format!("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{plan}");
    for (script, total) in
        [(answer("200 OK", "", &plan), Some(size)), (Script::Answer(unknown), None)]
    {
        let (address, _server) = serve(vec![script]).await;
        let told = Mutex::new(Vec::new());
        let tell = |now: Progress| told.lock().unwrap().push(now);
        let reply = client(&address).send_and_tell(&download(&target), &tell).await;
        assert_eq!(reply, Ok(Reply::Saved { size }));
        let told = told.into_inner().unwrap();
        assert_eq!(told[0], Progress { done: 0, total });
        assert_eq!(told.last(), Some(&Progress { done: size, total }));
        assert!(told.is_sorted_by_key(|now| now.done), "{told:?}");
    }
}

#[tokio::test]
async fn a_download_refuses_to_leave_wrike() {
    let folder = tempfile::tempdir().unwrap();
    for place in ["https://files.example.com/1", "http://www.wrike.com/1", "ftp://127.0.0.1/1"] {
        let location = format!("Location: {place}\r\n");
        let (address, _server) = serve(vec![answer("302 Found", &location, "")]).await;
        let error = client(&address).send(&download(&folder.path().join("a"))).await.unwrap_err();
        assert!(matches!(error, NetError::Status { code: 302, .. }), "{place}: {error:?}");
    }
    assert!(files(folder.path()).is_empty());
}

#[tokio::test]
async fn a_failed_download_changes_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let target = folder.path().join("plan.txt");
    std::fs::write(&target, "the old plan").unwrap();
    let started = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nthe ne";
    let gone = r#"{"error":"resource_not_found","errorDescription":"Attachment not found"}"#;
    let scripts = [
        (Script::Answer(started.into()), None),
        (Script::Stall(started.into()), None),
        (Script::Stall(String::new()), None),
        (answer("404 Not Found", "", gone), Some(ErrorCode::ResourceNotFound)),
    ];
    for (script, expected) in scripts {
        let (address, _server) = serve(vec![script]).await;
        match client(&address).send(&download(&target)).await.unwrap_err() {
            NetError::Status { error, .. } => assert_eq!(error, expected),
            NetError::Ambiguous { .. } => assert_eq!(expected, None),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "the old plan");
        assert_eq!(files(folder.path()), std::slice::from_ref(&target));
    }
}

#[tokio::test]
async fn an_upload_sends_the_raw_file() {
    let mut file = tempfile::NamedTempFile::new().unwrap();
    let content = "a line of the plan\n".repeat(20_000);
    file.write_all(content.as_bytes()).unwrap();
    let body = r#"{"kind":"attachments","data":[{"id":"A1","version":"1"}]}"#;
    let (address, server) = serve(vec![answer("200 OK", "", body)]).await;
    let request = Request::UploadAttachment {
        to: UploadTarget::Task("T1".into()),
        file_name: "Gartenpläne 1.txt".into(),
        source: file.path().into(),
    };
    let Ok(Reply::Attachments(list)) = client(&address).send(&request).await else {
        panic!("refused")
    };
    assert_eq!(list[0].version, Some(1));

    let received = server.await.unwrap().remove(0);
    let (head, body) = received.split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("POST /api/v4/tasks/T1/attachments HTTP/1.1\r\n"));
    assert_eq!(header(head, "content-type"), Some("application/octet-stream"));
    assert_eq!(header(head, "content-length"), Some(content.len().to_string().as_str()));
    assert_eq!(header(head, "transfer-encoding"), None);
    assert_eq!(header(head, "x-requested-with"), Some("XMLHttpRequest"));
    assert_eq!(header(head, "x-file-name"), Some("Gartenpl%C3%A4ne%201.txt"));
    assert!(body == content, "the content changed on the way");
}

#[tokio::test]
async fn a_missing_file_is_not_uploaded() {
    let folder = tempfile::tempdir().unwrap();
    for source in [folder.path().join("missing"), folder.path().to_owned()] {
        let request = Request::UploadAttachment {
            to: UploadTarget::Task("T1".into()),
            file_name: "plan".into(),
            source,
        };
        let error = client("http://127.0.0.1:9").send(&request).await.unwrap_err();
        assert!(matches!(error, NetError::Invalid { .. }), "{error:?}");
    }
}

#[test]
fn only_wrike_gets_the_token() {
    let accepted = [
        ("www.wrike.com", "www.wrike.com"),
        (" APP-EU.wrike.com\n", "app-eu.wrike.com"),
        ("https://app-us2.wrike.com/workspace.htm?acc=1#/inbox", "app-us2.wrike.com"),
        ("https://www.wrike.com:443", "www.wrike.com"),
        ("http://127.0.0.1:8080", "127.0.0.1"),
        ("http://[::1]:8080", "[::1]"),
    ];
    for (text, name) in accepted {
        assert_eq!(text.parse::<Host>().unwrap().name(), name, "{text}");
    }
    assert_eq!("https://www.wrike.com/a?b#c".parse::<Host>(), "www.wrike.com".parse());
    let refused = [
        "",
        "wrike.com.example.com",
        "notwrike.com",
        "http://www.wrike.com",
        "https://www.wrike.com:8443",
        "https://user:pass@www.wrike.com",
        "https://www.wrike.com@example.com",
        "https://example.com/www.wrike.com",
        "https://127.0.0.1",
        "http://localhost:8080",
        "http://192.168.0.1",
        "ftp://www.wrike.com",
    ];
    for text in refused {
        assert_eq!(text.parse::<Host>(), Err(SetupError::Host), "{text}");
    }
}

#[test]
fn tokens_are_checked_and_hidden() {
    let host = || "www.wrike.com".parse::<Host>().unwrap();
    let token = Token::new(" invented-token\n");
    assert_eq!(token, Token::new(TOKEN));
    let client = Client::new(host(), &token, Timeouts::default()).unwrap();
    assert!(!format!("{token:?} {client:?}").contains("invented"));
    for bad in ["", " ", "two\nlines"] {
        let result = Client::new(host(), &Token::new(bad), Timeouts::default());
        assert_eq!(result.unwrap_err(), SetupError::Token);
    }
}

#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn logs_never_contain_the_token_ids_or_content() {
    let log = Log::default();
    let writer = log.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        // A time such as T10:05 would look like the id T1.
        .without_time()
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let ok = r#"{"kind":"tasks","data":[{"id":"T1","title":"Private & title"}]}"#;
    let refused = r#"{"error":"not_allowed","errorDescription":"Private reason"}"#;
    let scripts =
        vec![answer("200 OK", "", ok), answer("403 Forbidden", "", refused), Script::HangUp];
    let (address, _server) = serve(scripts).await;
    let client = client(&address);
    let _ = client.send(&rename()).await;
    let _ = client.send(&rename()).await;
    let _ = client.send(&rename()).await;

    let log = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
    assert!(log.contains("/tasks/_") && log.contains("403"), "{log}");
    for secret in [TOKEN, "Private", "T1"] {
        assert!(!log.contains(secret), "{secret} is in the log:\n{log}");
    }
}
