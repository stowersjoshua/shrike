//! An application with the demo data, and agents that talk to it.

use std::sync::Arc;
use std::time::Duration;

use demo::DemoBackend;
use jiff::civil::Weekday;
use mcp::{Access, ClientId, Host, Kind, Question, Rule, Surroundings, bridge};
use model::{Backend, TaskDetail, TaskId};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf};

/// Longer than anything here takes, and shorter than anybody wants to wait.
const PATIENCE: Duration = Duration::from_secs(20);

pub struct App {
    pub backend: DemoBackend,
    pub host: Host,
    dir: TempDir,
}

pub fn around(backend: &DemoBackend) -> Surroundings {
    let clock = backend.clock().clone();
    Surroundings {
        now: Arc::new(move || clock.now()),
        first_weekday: Weekday::Monday,
        fixed_key: None,
    }
}

pub fn host(backend: &DemoBackend) -> Host {
    Host::new(Arc::new(backend.clone()), around(backend))
}

impl App {
    pub async fn open() -> Self {
        Self::with(DemoBackend::new()).await
    }

    pub async fn with(backend: DemoBackend) -> Self {
        let shown = Arc::new(backend.clone());
        Self::showing(shown, backend).await
    }

    /// Agents see `shown`, whose data is that of the demo.
    pub async fn showing(shown: Arc<dyn Backend>, backend: DemoBackend) -> Self {
        let host = Host::new(shown, around(&backend));
        host.load().await.unwrap();
        let dir = tempfile::tempdir().unwrap();
        let app = Self { backend, host, dir };
        app.host.listen(app.socket()).unwrap();
        app
    }

    pub fn socket(&self) -> std::path::PathBuf {
        self.dir.path().join("own").join("agents")
    }

    /// Adds an agent and starts its side.
    pub async fn agent(&self, access: Access) -> Agent {
        self.add("Agent", access).await.0
    }

    pub async fn add(&self, name: &str, access: Access) -> (Agent, ClientId) {
        let (id, key) = self.host.add(name, access).await.unwrap();
        self.wait_for_socket().await;
        (Agent::start(Some(self.socket()), Some(key.text().to_owned())), id)
    }

    pub async fn wait_for_socket(&self) {
        let socket = self.socket();
        until(|| std::os::unix::net::UnixStream::connect(&socket).is_ok()).await;
    }

    pub async fn detail(&self, task: TaskId) -> TaskDetail {
        self.backend.detail(task).await.unwrap()
    }

    /// The next question to the user.
    pub async fn question(&self) -> Question {
        let questions = self.host.questions();
        tokio::time::timeout(PATIENCE, questions.recv()).await.unwrap().unwrap()
    }
}

pub async fn until(is_so: impl Fn() -> bool) {
    let wait = async {
        while !is_so() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(PATIENCE, wait).await.unwrap();
}

/// One program that speaks MCP.
pub struct Agent {
    to: WriteHalf<DuplexStream>,
    from: tokio::io::Lines<BufReader<ReadHalf<DuplexStream>>>,
    last: i64,
    /// What came while something else was expected.
    pub notes: Vec<Value>,
}

impl Agent {
    pub fn start(socket: Option<std::path::PathBuf>, key: Option<String>) -> Self {
        let (ours, theirs) = tokio::io::duplex(1 << 20);
        let (input, output) = tokio::io::split(theirs);
        tokio::spawn(bridge::serve(socket, key, BufReader::new(input), output));
        let (from, to) = tokio::io::split(ours);
        Self { to, from: BufReader::new(from).lines(), last: 0, notes: Vec::new() }
    }

    pub async fn send(&mut self, message: &Value) {
        self.to.write_all(format!("{message}\n").as_bytes()).await.unwrap();
    }

    /// The next message of any kind.
    pub async fn hear(&mut self) -> Value {
        let line = tokio::time::timeout(PATIENCE, self.from.next_line()).await.unwrap();
        serde_json::from_str(&line.unwrap().unwrap()).unwrap()
    }

    /// Sends a request of the modern kind, and gives its number.
    pub async fn ask(&mut self, method: &str, mut params: Value) -> i64 {
        self.last += 1;
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let id = self.last;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).await;
        id
    }

    pub async fn answer(&mut self, id: i64) -> Value {
        loop {
            let mut message = self.hear().await;
            if message["id"] == id {
                assert_eq!(message.get("error"), None, "{message}");
                return message["result"].take();
            }
            self.notes.push(message);
        }
    }

    pub async fn start_call(&mut self, tool: &str, arguments: Value) -> i64 {
        self.ask("tools/call", json!({ "name": tool, "arguments": arguments })).await
    }

    pub async fn result(&mut self, id: i64) -> Result<Value, String> {
        let answer = self.answer(id).await;
        let text = answer["content"][0]["text"].as_str().unwrap().to_owned();
        if answer["isError"] == true {
            return Err(text);
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    pub async fn call(&mut self, tool: &str, arguments: Value) -> Result<Value, String> {
        let id = self.start_call(tool, arguments).await;
        self.result(id).await
    }

    /// For a call that has to work.
    pub async fn get(&mut self, tool: &str, arguments: Value) -> Value {
        self.call(tool, arguments.clone()).await.unwrap_or_else(|why| {
            panic!("{tool} {arguments}: {why}");
        })
    }

    /// For a call that has to fail.
    pub async fn fail(&mut self, tool: &str, arguments: Value) -> String {
        match self.call(tool, arguments.clone()).await {
            Ok(answer) => panic!("{tool} {arguments} worked: {answer}"),
            Err(why) => why,
        }
    }

    pub async fn tools(&mut self) -> Vec<String> {
        let id = self.ask("tools/list", json!({})).await;
        let answer = self.answer(id).await;
        let tools = answer["tools"].as_array().unwrap();
        tools.iter().map(|tool| tool["name"].as_str().unwrap().to_owned()).collect()
    }
}

/// Sees everything, and does everything of these kinds without a question.
pub fn allowed(kinds: &[Kind]) -> Access {
    Access { rules: kinds.iter().map(|kind| (*kind, Rule::Allow)).collect(), ..Access::default() }
}

pub fn free() -> Access {
    allowed(&Kind::ALL)
}

pub fn ids(answer: &Value) -> Vec<i64> {
    let mut ids: Vec<i64> = answer["tasks"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| t["id"].as_i64().unwrap())
        .collect();
    ids.sort_unstable();
    ids
}
