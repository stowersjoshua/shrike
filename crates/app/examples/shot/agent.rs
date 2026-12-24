//! An agent that works with the open window. It says to it what `shrike mcp` would say.

use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use gtk::glib;
use mcp::{Access, Host, Surroundings};
use model::{Backend, TaskId};
use serde_json::{Value, json};
use ui_kit::Clock;

const TURN: Duration = Duration::from_millis(20);
/// Ten seconds, for a machine that is busy with other things.
const TURNS: u32 = 500;

/// Everything that is different each time stands still.
pub fn agents(backend: Arc<dyn Backend>, clock: Clock) -> app::Agents {
    let around = Surroundings {
        now: Arc::new(move || clock.now()),
        first_weekday: ui_kit::first_weekday(),
        fixed_key: Some([0xa7; 32]),
    };
    app::Agents {
        host: Host::new(backend, around),
        data: mcp::Data::Demo,
        program: PathBuf::from("/usr/bin/shrike"),
    }
}

pub struct Agent(UnixStream);

impl Agent {
    /// The user adds it, and it connects.
    pub async fn add(agents: &app::Agents, name: &str, access: Access) -> Result<Self> {
        let (_, key) = agents.host.add(name, access).await?;
        Self::connect(agents, key.text()).await
    }

    pub async fn connect(agents: &app::Agents, key: &str) -> Result<Self> {
        let place = mcp::socket(agents.data).context("no directory for sockets")?;
        for _ in 0..TURNS {
            if let Ok(stream) = UnixStream::connect(&place) {
                stream.set_nonblocking(true)?;
                let mut agent = Self(stream);
                agent.say(&json!({ "hello": { "version": 1, "key": key } }))?;
                return Ok(agent);
            }
            glib::timeout_future(TURN).await;
        }
        bail!("the window does not listen to agents")
    }

    /// Wants another status for a task, and does not wait for what comes of it.
    pub fn set_status(&mut self, task: TaskId, status: &str) -> Result<()> {
        let arguments = json!({ "tasks": [{ "id": task.0, "status": status }] });
        self.say(&json!({ "call": { "id": 1, "tool": "update_tasks", "arguments": arguments } }))
    }

    fn say(&mut self, message: &Value) -> Result<()> {
        Ok(self.0.write_all(format!("{message}\n").as_bytes())?)
    }

    /// Waits for the end of a call. `None` if `is_enough` comes first.
    pub async fn answer(&mut self, is_enough: impl Fn() -> bool) -> Result<Option<String>> {
        let mut said = Vec::new();
        for _ in 0..TURNS {
            let mut part = [0; 4096];
            match self.0.read(&mut part) {
                Ok(0) => bail!("the window has let go of the agent"),
                Ok(n) => said.extend_from_slice(&part[..n]),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    let text = String::from_utf8_lossy(&said);
                    if let Some(answer) = text.lines().find(|line| line.contains("\"answer\"")) {
                        return Ok(Some(answer.to_owned()));
                    }
                    if is_enough() {
                        return Ok(None);
                    }
                    glib::timeout_future(TURN).await;
                }
                Err(error) => return Err(error.into()),
            }
        }
        bail!("the agent waited too long")
    }
}
