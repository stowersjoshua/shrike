//! What `shrike mcp` and the open application say to each other, a line of JSON for each message.
//!
//! This is not MCP: the protocol of the agents ends in `shrike mcp`, which lives as long as they
//! do. So it does not matter to an agent when the application is closed and opened again.

use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// After an update, the application that is open can be older than `shrike mcp`.
pub const VERSION: u32 = 1;
/// A longer line is an error and no message.
const LONGEST: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToHost {
    /// Always the first one.
    Hello {
        version: u32,
        key: String,
    },
    Tools {
        id: u64,
    },
    Call {
        id: u64,
        tool: String,
        arguments: Map<String, Value>,
    },
    /// Nobody waits for the answer any more.
    Cancel {
        id: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FromHost {
    Welcome,
    /// The reason is for the agent. Then the connection ends.
    Refused {
        why: String,
    },
    /// As MCP describes tools.
    Tools {
        id: u64,
        tools: Vec<Value>,
    },
    Answer {
        id: u64,
        answer: Answer,
    },
    /// The agent may do something else than before.
    ToolsChanged,
}

/// What a tool says.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub text: String,
    pub is_error: bool,
}

impl Answer {
    pub fn error(why: impl Into<String>) -> Self {
        Self { text: why.into(), is_error: true }
    }
}

/// Where the application waits. The demo and the simulator have places of their own, so that no
/// agent meets the wrong data. `None` without a directory for such things.
pub fn socket(kind: Data) -> Option<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|dir| !dir.is_empty());
    let runtime = runtime.map(PathBuf::from).or_else(usual_runtime_dir)?;
    let name = match kind {
        Data::Account => "agents",
        Data::Demo => "agents-demo",
        Data::Simulator => "agents-simulator",
    };
    Some(runtime.join("shrike").join(name))
}

/// Many agents start their programs with almost no environment.
fn usual_runtime_dir() -> Option<PathBuf> {
    let user = std::fs::metadata("/proc/self").ok()?.uid();
    Some(PathBuf::from(format!("/run/user/{user}"))).filter(|dir| dir.is_dir())
}

/// Whose tasks an agent reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Data {
    Account,
    Demo,
    Simulator,
}

/// The next line, without its end. `None` at the end. The last one may have no end.
pub async fn read_line(from: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let read = from.take(LONGEST).read_until(b'\n', &mut line).await?;
    if read == 0 {
        return Ok(None);
    }
    if line.last() == Some(&b'\n') {
        line.pop();
    } else if line.len() as u64 >= LONGEST {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "a message is too long"));
    }
    Ok(Some(line))
}

pub async fn read<T: DeserializeOwned>(
    from: &mut (impl AsyncBufRead + Unpin),
) -> io::Result<Option<T>> {
    match read_line(from).await? {
        Some(line) => Ok(Some(serde_json::from_slice(&line)?)),
        None => Ok(None),
    }
}

pub async fn write(to: &mut (impl AsyncWrite + Unpin), message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    to.write_all(&line).await?;
    to.flush().await
}
