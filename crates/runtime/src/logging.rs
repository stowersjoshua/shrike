//! A log for finding out what went wrong. It has no content: no titles, texts, names or tokens.
//!
//! Only our own crates write to it. Libraries may log what they send and receive.

use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread;

use tracing_subscriber::Layer;
use tracing_subscriber::filter::{EnvFilter, LevelFilter, Targets};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

use crate::{AccountError, Settings, disk};

const NAME: &str = "wrike-client.log";
const LARGEST: u64 = 2 << 20;
/// Older logs, besides the current one.
const OLD: u32 = 3;
/// Lines that wait for the disk. More are dropped, because nothing may wait for a log.
const WAITING: usize = 4096;
/// The crates whose lines are written. The interface and the application log through these names
/// too.
const OURS: [&str; 16] = [
    "app",
    "api",
    "markup",
    "model",
    "runtime",
    "store",
    "sync",
    "timeline",
    "ui_board",
    "ui_calendar",
    "ui_detail",
    "ui_gantt",
    "ui_kit",
    "ui_table",
    "wrike_client",
    "panic",
];

/// Writes the log to `$XDG_STATE_HOME/wrike-client/`, at most 8 MiB in all, and to the terminal
/// what `RUST_LOG` asks for. Call it once, before [`crate::start`].
///
/// Panics are logged with their place only, because their text can contain anything. The desktop
/// keeps what is written to the terminal in its journal, so the text is not there either, unless
/// a developer asks for it with `RUST_BACKTRACE`.
pub fn start_logging(settings: &Settings) -> Result<(), AccountError> {
    let file = lines(&settings.state).map_err(AccountError::storage)?;
    let ours = OURS.map(|name| (name, LevelFilter::INFO));
    let file = tracing_subscriber::fmt::layer()
        .with_ansi(false)
        .with_writer(file)
        // Requests, with their kind and what became of them.
        .with_filter(Targets::new().with_targets(ours).with_target("api", LevelFilter::DEBUG));
    let terminal = tracing_subscriber::fmt::layer().with_writer(io::stderr).with_filter(
        EnvFilter::builder().with_default_directive(LevelFilter::WARN.into()).from_env_lossy(),
    );
    tracing_subscriber::registry()
        .with(file)
        .with(terminal)
        .try_init()
        .map_err(AccountError::storage)?;
    let usual = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        let place = info.location().map(ToString::to_string).unwrap_or_default();
        let thread = thread::current();
        let thread = thread.name().unwrap_or_default();
        tracing::error!(target: "panic", place, thread, "something is broken");
        if env::var_os("RUST_BACKTRACE").is_some_and(|value| value != "0") {
            usual(info);
        }
    }));
    Ok(())
}

/// Sends whole lines to the thread that writes them.
#[derive(Clone)]
struct Lines(SyncSender<Vec<u8>>);

impl Write for Lines {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let _ = self.0.try_send(line.to_owned());
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl MakeWriter<'_> for Lines {
    type Writer = Self;

    fn make_writer(&self) -> Self {
        self.clone()
    }
}

fn lines(dir: &Path) -> io::Result<Lines> {
    disk::private_dir(dir)?;
    let mut log = Log::open(dir.join(NAME), LARGEST)?;
    let (sender, receiver): (_, Receiver<Vec<u8>>) = sync_channel(WAITING);
    let work = move || {
        for line in receiver {
            // Without a log everything else still works.
            let _ = log.write(&line);
        }
    };
    thread::Builder::new().name("log".to_owned()).spawn(work)?;
    Ok(Lines(sender))
}

struct Log {
    path: PathBuf,
    file: File,
    size: u64,
    largest: u64,
}

impl Log {
    fn open(path: PathBuf, largest: u64) -> io::Result<Self> {
        let file = OpenOptions::new().append(true).create(true).mode(0o600).open(&path)?;
        let size = file.metadata()?.len();
        Ok(Self { path, file, size, largest })
    }

    fn write(&mut self, line: &[u8]) -> io::Result<()> {
        if self.size > 0 && self.size + line.len() as u64 > self.largest {
            for number in (1..OLD).rev() {
                let _ = fs::rename(self.old(number), self.old(number + 1));
            }
            fs::rename(&self.path, self.old(1))?;
            *self = Self::open(self.path.clone(), self.largest)?;
        }
        self.file.write_all(line)?;
        self.size += line.len() as u64;
        Ok(())
    }

    fn old(&self, number: u32) -> PathBuf {
        self.path.with_extension(format!("log.{number}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_logs_move_aside_and_the_oldest_goes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(NAME);
        let mut log = Log::open(path.clone(), 10).unwrap();
        for number in 0..6 {
            log.write(format!("line {number}\n").as_bytes()).unwrap();
        }
        let read = |path: PathBuf| fs::read_to_string(path).unwrap();
        assert_eq!(read(path.clone()), "line 5\n");
        assert_eq!([1, 2, 3].map(|n| read(log.old(n))), ["line 4\n", "line 3\n", "line 2\n"]);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 4);
        drop(log);
        Log::open(path.clone(), 100).unwrap().write(b"more\n").unwrap();
        assert_eq!(read(path), "line 5\nmore\n", "a new start goes on where the last one ended");
    }
}
