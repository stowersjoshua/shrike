//! New versions of the application.
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use model::Backend;

use super::{Bench, engine, eventually, pause, ready, wait};
use crate::account::start_with;
use crate::{Accounts, LocalBackend};

const NOTES: &str = r#"{"tag_name":"v0.4.0","body":"Weeks in\r\nthe calendar.\r\n\r\n## More"}"#;

/// Stands in for GitHub. Gives these answers, the last one again and again.
struct Releases {
    address: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Releases {
    fn new(answers: Vec<(u16, &'static str)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/latest", listener.local_addr().unwrap());
        let requests = Arc::<Mutex<Vec<String>>>::default();
        let heard = requests.clone();
        // Ends with the test process.
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                let mut connection = connection.unwrap();
                let lines = BufReader::new(connection.try_clone().unwrap()).lines();
                let request = lines.map_while(Result::ok).take_while(|line| !line.is_empty());
                let request = request.collect::<Vec<_>>().join("\n").to_lowercase();
                let mut heard = heard.lock().unwrap();
                let (status, body) = answers[heard.len().min(answers.len() - 1)];
                heard.push(request);
                drop(heard);
                let size = body.len();
                let answer = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {size}\r\nconnection: close\r\n\r\n{body}"
                );
                // The other side may be gone.
                let _ = connection.write_all(answer.as_bytes());
            }
        });
        Self { address, requests }
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }

    fn start(&self, bench: &Bench) -> (Accounts, LocalBackend) {
        self.start_with_pause(bench, Duration::from_millis(10))
    }

    /// `pause` is the time after a failure.
    fn start_with_pause(&self, bench: &Bench, pause: Duration) -> (Accounts, LocalBackend) {
        let settings = bench.settings().with_releases(&self.address).with_glance(pause);
        ready(wait(start_with(settings, engine)).unwrap())
    }
}

#[test]
fn cap_updates__notice_comes_with_the_first_newer_version() {
    let bench = Bench::new();
    let releases = Releases::new(vec![(200, r#"{"tag_name":"v0.3.0"}"#), (200, NOTES)]);
    let (_accounts, backend) = releases.start(&bench);
    let new = wait(backend.newer_version("0.3.0".to_owned())).unwrap();
    assert_eq!((new.number.as_str(), new.summary.as_str()), ("0.4.0", "Weeks in the calendar."));
    let requests = releases.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains("user-agent: shrike\n") || requests[0].ends_with(": shrike"));
    for private in ["0.3.0", "authorization", "cookie", "sim-token"] {
        assert!(!requests[0].contains(private), "nobody has to know this: {}", requests[0]);
    }
}

#[test]
fn cap_updates__notice_needs_one_request_in_half_a_day() {
    let bench = Bench::new();
    let releases = Releases::new(vec![(200, NOTES)]);
    let (_accounts, backend) = releases.start_with_pause(&bench, Duration::from_secs(3600));
    assert_eq!(wait(backend.newer_version("0.3.0".to_owned())).unwrap().number, "0.4.0");
    // The user has that one now, or does not want it.
    let reply = backend.newer_version("0.4.0".to_owned());
    wait(async {
        assert!(tokio::time::timeout(Duration::from_millis(100), reply).await.is_err());
    });
    // Another window.
    assert_eq!(wait(backend.newer_version("0.3.0".to_owned())).unwrap().number, "0.4.0");
    assert_eq!(releases.count(), 1);
}

#[test]
fn cap_updates__quiet_without_an_answer_that_makes_sense() {
    let bench = Bench::new();
    let odd = [
        (500, "{}"),
        (403, r#"{"message":"rate limit"}"#),
        (200, "<html>Sign in to this network</html>"),
        (200, "{}"),
        (200, r#"{"tag_name":"snapshot-0123abc"}"#),
        (302, ""),
        (200, r#"{"tag_name":"v0.2.9","body":null}"#),
    ];
    let count = odd.len();
    let releases = Releases::new(odd.into());
    let (_accounts, backend) = releases.start(&bench);
    let answer = Arc::new(Mutex::new(None));
    let told = answer.clone();
    let reply = backend.newer_version("0.3.0".to_owned());
    std::thread::spawn(move || *told.lock().unwrap() = Some(wait(reply)));
    eventually("all of them were given", || releases.count() > count);
    assert!(answer.lock().unwrap().is_none());
    // Without a network it goes on as well.
    let (_accounts, backend) = {
        let bench = Bench::new();
        let settings = bench.settings().with_releases("http://127.0.0.1:1/latest");
        ready(wait(start_with(settings, engine)).unwrap())
    };
    let reply = backend.newer_version("0.3.0".to_owned());
    wait(async {
        assert!(tokio::time::timeout(Duration::from_millis(200), reply).await.is_err());
    });
}

#[test]
fn cap_updates__off_ends_the_asking() {
    let bench = Bench::new();
    let releases = Releases::new(vec![(500, "")]);
    let (accounts, backend) = releases.start(&bench);
    pause(50);
    assert_eq!(releases.count(), 0, "nobody wants to know");
    let reply = backend.newer_version("0.3.0".to_owned());
    eventually("it asks", || releases.count() > 2);
    drop(reply);
    pause(50);
    let count = releases.count();
    pause(100);
    assert_eq!(releases.count(), count, "nobody waits any more");
    // Closing does not wait for it either.
    let reply = backend.newer_version("0.3.0".to_owned());
    wait(accounts.close()).unwrap();
    assert!(wait(reply).is_err());
}
