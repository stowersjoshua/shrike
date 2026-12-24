//! The socket on which agents reach the open application.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::UnixStream as Knock;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::BufReader;
use tokio::net::{UnixListener, UnixStream};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::JoinSet;

use crate::host::{Host, Pass};
use crate::tools;
use crate::wire::{self, Answer, FromHost, ToHost};

/// Whoever says nothing in this time is no agent.
const PATIENCE: Duration = Duration::from_secs(5);
/// More at once are not agents either, but a mistake in a program.
const CONNECTIONS: usize = 64;
/// Calls of one agent that are worked on at the same time.
const CALLS: usize = 16;

/// Ends with [`stop`](Self::stop), or when it is dropped.
#[derive(Debug)]
pub(crate) struct Listening {
    runtime: Option<Runtime>,
    at: PathBuf,
    /// Whether the socket there belongs to this process.
    is_ours: Arc<AtomicBool>,
}

impl Listening {
    pub fn start(host: Host, at: PathBuf) -> io::Result<Self> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("agents")
            .enable_all()
            .build()?;
        let place = at.clone();
        let is_ours = Arc::new(AtomicBool::new(false));
        let taken = is_ours.clone();
        runtime.spawn(async move {
            let changed = host.subscribe();
            let mut trouble = None;
            loop {
                // Nobody can knock where nobody is expected.
                if host.has_clients() {
                    if let Err(error) = welcome(&host, &place, &changed, &taken).await {
                        // It is tried again and again, but one line in the log is enough.
                        if trouble.replace(error.kind()) != Some(error.kind()) {
                            tracing::warn!(%error, "agents cannot connect");
                        }
                        // Something else may be there and go away.
                        tokio::time::sleep(PATIENCE).await;
                    }
                } else if changed.recv().await.is_err() {
                    return;
                }
            }
        });
        Ok(Self { runtime: Some(runtime), at, is_ours })
    }

    pub fn stop(self) {
        drop(self);
    }
}

impl Drop for Listening {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            // Does not wait, because this is the main thread.
            runtime.shutdown_background();
            if self.is_ours.load(Ordering::Relaxed) {
                let _gone = fs::remove_file(&self.at);
            }
        }
    }
}

/// Takes the place, unless somebody is there.
fn bind(at: &Path) -> io::Result<UnixListener> {
    let dir = at.parent().ok_or(io::ErrorKind::InvalidInput)?;
    match fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    if fs::metadata(dir)?.mode() & 0o077 != 0 {
        let why = "other users can reach the directory of the socket";
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, why));
    }
    if at.exists() {
        if Knock::connect(at).is_ok() {
            let why = "another Shrike already answers agents";
            return Err(io::Error::new(io::ErrorKind::AddrInUse, why));
        }
        // Left behind by one that ended too early.
        fs::remove_file(at)?;
    }
    UnixListener::bind(at)
}

/// Lets agents in until there are none any more.
async fn welcome(
    host: &Host,
    at: &Path,
    changed: &async_channel::Receiver<()>,
    is_ours: &AtomicBool,
) -> io::Result<()> {
    let listener = bind(at)?;
    is_ours.store(true, Ordering::Relaxed);
    tracing::info!("agents can connect");
    let room = Arc::new(Semaphore::new(CONNECTIONS));
    let mut connections = JoinSet::new();
    while host.has_clients() {
        let (stream, _) = tokio::select! {
            stream = listener.accept() => match stream {
                Ok(stream) => stream,
                Err(error) => {
                    // Those who are connected stay.
                    tracing::warn!(%error, "an agent could not connect");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
            },
            _ = changed.recv() => continue,
        };
        while connections.try_join_next().is_some() {}
        let Ok(place) = room.clone().try_acquire_owned() else { continue };
        let host = host.clone();
        connections.spawn(async move {
            if let Err(error) = talk(&host, stream).await {
                // Never what was said.
                tracing::debug!(kind = ?error.kind(), "the connection of an agent has ended");
            }
            drop(place);
        });
    }
    drop(listener);
    is_ours.store(false, Ordering::Relaxed);
    let _gone = fs::remove_file(at);
    tracing::info!("no agent can connect any more");
    Ok(())
}

/// Calls that are not over, each with what calls it off.
type Running = Arc<Mutex<HashMap<u64, oneshot::Sender<()>>>>;

async fn talk(host: &Host, stream: UnixStream) -> io::Result<()> {
    // The directory lets nobody else in. This holds even if somebody opens it up.
    let is_same_user = fs::metadata("/proc/self")?.uid() == stream.peer_cred()?.uid();
    if !is_same_user {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let (from, mut to) = stream.into_split();
    let mut from = BufReader::new(from);
    let hello = tokio::time::timeout(PATIENCE, wire::read(&mut from)).await?;
    let Some(ToHost::Hello { version, key }) = hello? else {
        return Err(io::ErrorKind::InvalidData.into());
    };
    let entered = match version {
        wire::VERSION => host.enter(&key),
        older if older < wire::VERSION => {
            Err("Shrike was updated. Ask the user to start your program again.".to_owned())
        }
        _ => Err("Shrike was updated while it was open. Ask the user to close it and open it \
                  again."
            .to_owned()),
    };
    let pass = match entered {
        Ok(pass) => pass,
        Err(why) => return wire::write(&mut to, &FromHost::Refused { why }).await,
    };
    wire::write(&mut to, &FromHost::Welcome).await?;
    tracing::debug!("an agent has connected");

    let (say, mut said) = mpsc::channel::<FromHost>(32);
    let mut work = JoinSet::new();
    work.spawn(async move {
        while let Some(message) = said.recv().await {
            if wire::write(&mut to, &message).await.is_err() {
                break;
            }
        }
    });
    work.spawn(tell_changes(host.clone(), pass.clone(), say.clone()));
    let running = Running::default();
    let result = listen(host, &pass, &mut from, &say, &running).await;
    // The agent has gone, and nobody should be asked about something that it wanted. What is
    // already being written goes on, because it does not run in here.
    for (_, cancel) in lock(&running).drain() {
        let _told = cancel.send(());
    }
    work.shutdown().await;
    result
}

fn lock(running: &Running) -> std::sync::MutexGuard<'_, HashMap<u64, oneshot::Sender<()>>> {
    running.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn listen(
    host: &Host,
    pass: &Pass,
    from: &mut (impl tokio::io::AsyncBufRead + Unpin),
    say: &mpsc::Sender<FromHost>,
    running: &Running,
) -> io::Result<()> {
    let calls = Arc::new(Semaphore::new(CALLS));
    while let Some(message) = wire::read::<ToHost>(from).await? {
        match message {
            ToHost::Hello { .. } => return Err(io::ErrorKind::InvalidData.into()),
            ToHost::Tools { id } => {
                let tools = host.admit(pass).map(|client| tools::list(&client.access));
                // Each of them says why it does not work. Without any, nobody would hear it.
                let tools = tools.unwrap_or_else(|_| tools::all());
                say.send(FromHost::Tools { id, tools }).await.map_err(gone)?;
            }
            ToHost::Cancel { id } => {
                let cancel = lock(running).remove(&id);
                if let Some(cancel) = cancel {
                    let _told = cancel.send(());
                }
            }
            ToHost::Call { id, tool, arguments } => {
                let (cancel, canceled) = oneshot::channel();
                lock(running).insert(id, cancel);
                let (host, pass, say) = (host.clone(), pass.clone(), say.clone());
                let (running, calls) = (running.clone(), calls.clone());
                tokio::spawn(async move {
                    let _place = calls.acquire().await;
                    let answer = match host.admit(&pass) {
                        Ok(client) => tools::call(&host, client, &tool, arguments, canceled).await,
                        Err(why) => Answer::error(why),
                    };
                    lock(&running).remove(&id);
                    // The agent may be gone.
                    let _said = say.send(FromHost::Answer { id, answer }).await;
                });
            }
        }
    }
    Ok(())
}

fn gone<T>(_: T) -> io::Error {
    io::ErrorKind::BrokenPipe.into()
}

/// Tells the agent when it has other tools than before. What it has now is looked up at once and
/// not when the work begins, because until then it may have got a list and the user changed it.
fn tell_changes(
    host: Host,
    pass: Pass,
    say: mpsc::Sender<FromHost>,
) -> impl Future<Output = ()> + Send {
    let tools =
        move |host: &Host| host.look_up(&pass).map(|client| tools::list(&client.access)).ok();
    let changed = host.subscribe();
    let mut before = tools(&host);
    async move {
        while changed.recv().await.is_ok() {
            let now = tools(&host);
            if now != before && say.send(FromHost::ToolsChanged).await.is_err() {
                return;
            }
            before = now;
        }
    }
}
