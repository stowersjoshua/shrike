//! `shrike mcp`: the program that an agent starts. It speaks MCP on its standard input and output,
//! and asks the open application. It lives as long as the agent wants, also while the application
//! is closed.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;

use crate::protocol::{self, Wish};
use crate::tools;
use crate::wire::{self, Answer, Data, FromHost, ToHost};

/// The environment variable with the key of the agent. Not an argument, because everybody on the
/// computer can see the arguments of a program.
pub const KEY: &str = "SHRIKE_MCP_KEY";

/// How long calls may still take after the agent has closed the input.
const REST: Duration = Duration::from_secs(2);

/// How often to look whether the application is open again.
const KNOCK_AGAIN: Duration = Duration::from_secs(2);
/// An application that does not say hello in this time is stuck.
const PATIENCE: Duration = Duration::from_secs(10);

const CLOSED: &str = "Shrike is not open, or no agent has access in it. Ask the user to open \
                      Shrike, then try again.";
const BROKEN_OFF: &str = "Shrike was closed before it answered. If this was a change, it may or \
                          may not have been made: look at the tasks before you try again.";
const NO_KEY: &str = "This agent has no key. Ask the user to add it in the preferences of Shrike, \
                      under Agents, and to use the settings that are shown there.";

/// Runs until the agent closes the input.
pub fn run(data: Data) -> io::Result<()> {
    let key = std::env::var(KEY).ok();
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let input = BufReader::new(tokio::io::stdin());
    let result = runtime.block_on(serve(wire::socket(data), key, input, tokio::io::stdout()));
    // Reading the input cannot be interrupted, and nobody needs it any more.
    runtime.shutdown_background();
    result
}

/// The same with any input and output, for tests. `socket` is where the application listens.
pub async fn serve(
    socket: Option<PathBuf>,
    key: Option<String>,
    mut input: impl AsyncBufRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let (say, mut said) = mpsc::unbounded_channel();
    let key = key.map(|key| key.trim().to_owned()).filter(|key| !key.is_empty());
    let line = Line { say, socket, key, state: Mutex::default(), opening: Default::default() };
    let line = Arc::new(line);
    let hear = async {
        let mut work = JoinSet::new();
        let mut has_greeted = false;
        while let Some(message) = wire::read_line(&mut input).await? {
            while work.try_join_next().is_some() {}
            if !message.trim_ascii().is_empty() {
                hear(&line, &message, &mut has_greeted, &mut work);
            }
        }
        // For somebody who tries it out by hand and sends everything at once. Not for long: a
        // question to the user has no meaning when the agent is gone.
        let rest = async { while work.join_next().await.is_some() {} };
        let _late = tokio::time::timeout(REST, rest).await;
        io::Result::Ok(())
    };
    let speak = async {
        while let Some(message) = said.recv().await {
            wire::write(&mut output, &message).await?;
        }
        io::Result::Ok(())
    };
    // The agent has gone when the input ends, or when nobody takes the output any more.
    let result = tokio::select! {
        result = hear => result,
        result = speak => return result,
        () = line.stay_connected() => Ok(()),
    };
    while let Ok(message) = said.try_recv() {
        wire::write(&mut output, &message).await?;
    }
    // The last message may have been on its way when the input ended.
    output.flush().await?;
    result
}

/// Never waits, so that a call that takes long holds up nothing.
fn hear(line: &Arc<Line>, message: &[u8], has_greeted: &mut bool, work: &mut JoinSet<()>) {
    match protocol::read(message, *has_greeted) {
        Wish::Nothing => {}
        Wish::Say(message) => line.say(message),
        Wish::Greeted(message) => {
            *has_greeted = true;
            line.state().has_greeted = true;
            line.say(message);
        }
        Wish::Listen { id, to_tools } => {
            line.say(protocol::listening(&id, to_tools));
            if !to_tools {
                // Nothing else is ever told.
                return;
            }
            line.state().listeners.push(id);
            // Without a connection nobody would hear of anything.
            let line = line.clone();
            work.spawn(async move { drop(line.connection().await) });
        }
        Wish::Cancel { id } => line.cancel(&id),
        Wish::Tools { id, era } => {
            let line = line.clone();
            let canceled = line.begin(&id);
            work.spawn(async move {
                if let Some(tools) = line.until(canceled, line.tools()).await {
                    line.finish(&id, protocol::tools(&id, &tools, era));
                }
            });
        }
        Wish::Call { id, era, tool, arguments } => {
            let line = line.clone();
            let canceled = line.begin(&id);
            work.spawn(async move {
                if let Some(answer) = line.until(canceled, line.call(tool, arguments)).await {
                    line.finish(&id, protocol::answer(&id, &answer, era));
                }
            });
        }
    }
}

/// The agent on one side and the application on the other.
struct Line {
    /// To the agent.
    say: mpsc::UnboundedSender<Value>,
    socket: Option<PathBuf>,
    key: Option<String>,
    state: Mutex<State>,
    /// Held while connecting, so that this happens once for several calls.
    opening: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct State {
    has_greeted: bool,
    /// Requests of the agent that want to hear when the tools change.
    listeners: Vec<Value>,
    /// Requests that are not answered yet, by their ids as text.
    open: HashMap<String, oneshot::Sender<()>>,
    connection: Option<Connection>,
    /// So that an answer never reaches a call from before.
    last: u64,
    /// Whether the agent has a list of tools from another connection, or from a time when nobody
    /// knew what it may do.
    has_tools: bool,
}

#[derive(Clone)]
struct Connection {
    number: u64,
    say: mpsc::UnboundedSender<ToHost>,
    waiting: Arc<Mutex<Waiting>>,
}

/// Who waits for an answer of the application. `None` once the connection has ended.
struct Waiting(Option<HashMap<u64, oneshot::Sender<FromHost>>>);

/// The connection has ended before the answer came.
#[derive(Clone, Copy)]
struct Lost {
    /// Whether the application may have got the message.
    was_sent: bool,
}

impl Line {
    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn say(&self, message: Value) {
        // It fails when the agent is gone, and then everything ends.
        let _said = self.say.send(message);
    }

    fn begin(&self, id: &Value) -> oneshot::Receiver<()> {
        let (cancel, canceled) = oneshot::channel();
        self.state().open.insert(id.to_string(), cancel);
        canceled
    }

    fn cancel(&self, id: &Value) {
        let mut state = self.state();
        state.listeners.retain(|listener| listener != id);
        if let Some(cancel) = state.open.remove(&id.to_string()) {
            let _told = cancel.send(());
        }
    }

    /// Answers a request, unless it was canceled in the last moment.
    fn finish(&self, id: &Value, answer: Value) {
        let is_open = self.state().open.remove(&id.to_string()).is_some();
        if is_open {
            self.say(answer);
        }
    }

    /// `None` if it was canceled. Such a request must not be answered.
    async fn until<T>(
        &self,
        canceled: oneshot::Receiver<()>,
        work: impl Future<Output = T>,
    ) -> Option<T> {
        tokio::select! {
            result = work => Some(result),
            Ok(()) = canceled => None,
        }
    }

    /// Opens a new connection when one has ended. Otherwise an agent that waits to hear of other
    /// tools would wait forever once the application was closed.
    async fn stay_connected(self: &Arc<Self>) {
        loop {
            tokio::time::sleep(KNOCK_AGAIN).await;
            let is_wanted = {
                let state = self.state();
                (state.has_greeted || !state.listeners.is_empty()) && state.connection.is_none()
            };
            if is_wanted {
                // The next call says what is wrong, if it still is.
                drop(self.connection().await);
            }
        }
    }

    async fn tools(self: &Arc<Self>) -> Vec<Value> {
        let connection = self.connection().await;
        self.state().has_tools = true;
        if let Ok(connection) = connection {
            let answer = self.ask(&connection, |id| ToHost::Tools { id }).await;
            if let Ok(FromHost::Tools { tools, .. }) = answer {
                return tools;
            }
        }
        // An empty list would look as if there was nothing to use. Each tool then says what is
        // wrong, and that can be told to the user.
        tools::all()
    }

    async fn call(self: &Arc<Self>, tool: String, arguments: Map<String, Value>) -> Answer {
        let mut is_again = false;
        loop {
            let connection = match self.connection().await {
                Ok(connection) => connection,
                Err(why) => return Answer::error(why),
            };
            let call = |id| ToHost::Call { id, tool: tool.clone(), arguments: arguments.clone() };
            let was_sent = match self.ask(&connection, call).await {
                Ok(FromHost::Answer { answer, .. }) => return answer,
                Ok(_) => true,
                Err(Lost { was_sent }) => was_sent,
            };
            // The application was closed. It may be open again by now, but nothing must happen
            // twice.
            if is_again || (was_sent && !tools::only_looks(&tool)) {
                return Answer::error(BROKEN_OFF);
            }
            is_again = true;
            self.forget(&connection);
        }
    }

    async fn ask(
        &self,
        connection: &Connection,
        message: impl FnOnce(u64) -> ToHost,
    ) -> Result<FromHost, Lost> {
        let id = {
            let mut state = self.state();
            state.last += 1;
            state.last
        };
        let (answer, answered) = oneshot::channel();
        let not_sent = Lost { was_sent: false };
        lock(&connection.waiting).0.as_mut().ok_or(not_sent)?.insert(id, answer);
        // If the agent calls this off, this future is dropped, and the application hears of it.
        let mut call_off = CallOff { connection: Some(connection), id };
        connection.say.send(message(id)).map_err(|_| not_sent)?;
        let answer = answered.await.map_err(|_| Lost { was_sent: true });
        call_off.connection = None;
        answer
    }

    /// The next call opens a new one.
    fn forget(&self, connection: &Connection) {
        let mut state = self.state();
        if state.connection.as_ref().is_some_and(|now| now.number == connection.number) {
            state.connection = None;
        }
    }

    /// The one that is open, or a new one.
    async fn connection(self: &Arc<Self>) -> Result<Connection, String> {
        let _opening = self.opening.lock().await;
        if let Some(connection) = self.state().connection.clone() {
            return Ok(connection);
        }
        let key = self.key.clone().ok_or(NO_KEY)?;
        let socket = self.socket.as_deref().ok_or(CLOSED)?;
        let opened = tokio::time::timeout(PATIENCE, open(socket, key)).await;
        let (from, to) = opened.map_err(|_| CLOSED)??;
        let (say, said) = mpsc::unbounded_channel();
        let number = {
            let mut state = self.state();
            state.last += 1;
            state.last
        };
        let waiting = Arc::new(Mutex::new(Waiting(Some(HashMap::new()))));
        let connection = Connection { number, say, waiting };
        let had_tools = {
            let mut state = self.state();
            state.connection = Some(connection.clone());
            std::mem::take(&mut state.has_tools)
        };
        tokio::spawn(self.clone().keep(connection.clone(), from, to, said));
        if had_tools {
            self.tell_tools_changed();
        }
        Ok(connection)
    }

    /// Passes messages on until the connection ends.
    async fn keep(
        self: Arc<Self>,
        connection: Connection,
        mut from: impl AsyncBufRead + Unpin,
        mut to: impl AsyncWrite + Unpin,
        mut said: mpsc::UnboundedReceiver<ToHost>,
    ) {
        let hear = async {
            while let Ok(Some(message)) = wire::read::<FromHost>(&mut from).await {
                match message {
                    FromHost::ToolsChanged => self.tell_tools_changed(),
                    FromHost::Tools { id, .. } | FromHost::Answer { id, .. } => {
                        let waiting =
                            lock(&connection.waiting).0.as_mut().and_then(|all| all.remove(&id));
                        if let Some(waiting) = waiting {
                            // Whoever asked may have given up.
                            let _told = waiting.send(message);
                        }
                    }
                    FromHost::Welcome | FromHost::Refused { .. } => {}
                }
            }
        };
        let speak = async {
            while let Some(message) = said.recv().await {
                if wire::write(&mut to, &message).await.is_err() {
                    break;
                }
            }
        };
        tokio::select! {
            () = hear => {}
            () = speak => {}
        }
        self.forget(&connection);
        // Dropping what waits tells it that no answer comes any more.
        lock(&connection.waiting).0 = None;
    }

    fn tell_tools_changed(&self) {
        let state = self.state();
        for listener in &state.listeners {
            self.say(protocol::tools_changed(Some(listener)));
        }
        if state.has_greeted {
            self.say(protocol::tools_changed(None));
        }
    }
}

/// Tells the application that nobody waits for an answer any more, when it is dropped.
struct CallOff<'a> {
    connection: Option<&'a Connection>,
    id: u64,
}

impl Drop for CallOff<'_> {
    fn drop(&mut self) {
        if let Some(connection) = self.connection {
            let _told = connection.say.send(ToHost::Cancel { id: self.id });
            if let Some(waiting) = lock(&connection.waiting).0.as_mut() {
                waiting.remove(&self.id);
            }
        }
    }
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Connects and shows the key. The error is for the agent.
async fn open(
    socket: &Path,
    key: String,
) -> Result<(impl AsyncBufRead + Unpin + use<>, impl AsyncWrite + Unpin + use<>), String> {
    let stream = UnixStream::connect(socket).await.map_err(|_| CLOSED)?;
    let (from, mut to) = stream.into_split();
    let mut from = BufReader::new(from);
    let hello = ToHost::Hello { version: wire::VERSION, key };
    wire::write(&mut to, &hello).await.map_err(|_| CLOSED)?;
    match wire::read(&mut from).await {
        Ok(Some(FromHost::Welcome)) => Ok((from, to)),
        Ok(Some(FromHost::Refused { why })) => Err(why),
        _ => Err(CLOSED.to_owned()),
    }
}
