//! Runs the real program in a headless compositor, away from the user's files, keyring and screen.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

pub type Failure = Box<dyn std::error::Error>;

/// A home directory that goes away at the end of the test. The program can start in it again.
pub struct Home(PathBuf);

impl Home {
    pub fn new(name: &str) -> Result<Self, Failure> {
        // Short on purpose: the paths of sockets are limited to about a hundred characters.
        let path = std::env::temp_dir().join(format!("wrike-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path)?;
        let mut permissions = std::fs::metadata(&path)?.permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o700);
        std::fs::set_permissions(&path, permissions)?;
        Ok(Self(path))
    }

    pub fn data(&self) -> PathBuf {
        self.0.join("share")
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}

/// The program on a desktop with nothing but a compositor: no session bus, no portals and no
/// support for screen readers.
pub struct Desktop {
    /// Where the compositor has its socket.
    place: PathBuf,
    child: Child,
    /// Has no key, but there is a keyboard from the beginning. Otherwise the first key can be
    /// pressed before the program has heard that there is one now, and it is lost.
    keyboard: Option<Child>,
    lines: Receiver<String>,
    log: Vec<String>,
}

impl Desktop {
    pub fn start(home: &Home, variables: &[(&str, &str)], words: &[&str]) -> Result<Self, Failure> {
        // One for each start, so that a second one next to it does not find the wrong socket.
        let number = std::fs::read_dir(&home.0)?.count();
        let place = home.0.join(format!("run{number}"));
        std::fs::create_dir(&place)?;
        let mut child = Command::new("timeout")
            .args(["100", "cage", "--", env!("CARGO_BIN_EXE_wrike-client")])
            .args(words)
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            // The other tests turn it off, which hides what goes wrong without a bus for it.
            .env_remove("GTK_A11Y")
            .env_remove("AT_SPI_BUS_ADDRESS")
            .env("XDG_RUNTIME_DIR", &place)
            .env("HOME", &home.0)
            .env("XDG_CONFIG_HOME", home.0.join("config"))
            .env("XDG_DATA_HOME", home.0.join("share"))
            .env("XDG_STATE_HOME", home.0.join("state"))
            .env("XDG_CACHE_HOME", home.0.join("cache"))
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .env("DBUS_SYSTEM_BUS_ADDRESS", "disabled:")
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("GDK_BACKEND", "wayland")
            .env("GDK_DEBUG", "no-portals")
            .env("GSETTINGS_BACKEND", "memory")
            .env("GSK_RENDERER", "cairo")
            // Nobody listens there. Whatever goes wrong, a test must never reach the real Wrike;
            // the simulator is asked without a proxy.
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("https_proxy", "http://127.0.0.1:9")
            .env("ALL_PROXY", "http://127.0.0.1:9")
            .env_remove("NO_PROXY")
            .env_remove("no_proxy")
            .env("NO_COLOR", "1")
            .env("RUST_LOG", "warn,app=debug,ui_kit=trace")
            .envs(variables.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                format!("run this with ./dev/run, which has the compositor: {error}")
            })?;
        let (send, lines) = channel();
        if let Some(stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    if send.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        let mut desktop = Self { place, child, keyboard: None, lines, log: Vec::new() };
        // The socket is there by now.
        desktop.until("Starting headless backend")?;
        desktop.keyboard = Some(desktop.command("wtype", &["-s", "100000"])?.spawn()?);
        Ok(desktop)
    }

    /// Waits until the program logs this. Fails if it ends before that.
    pub fn until(&mut self, text: &str) -> Result<(), Failure> {
        if self.logs_within(text, 20)? {
            return Ok(());
        }
        let name = format!("failed-{}.png", self.child.id());
        let picture = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        let path = picture.to_string_lossy();
        let seen = match self.tool("grim", &[&path]) {
            Ok(()) => format!("see {path}"),
            Err(error) => format!("no picture: {error}"),
        };
        Err(format!("no \"{text}\" ({seen}) from the program:\n{}", self.log.join("\n")).into())
    }

    /// The same for something that may have been logged already.
    pub fn ever(&mut self, text: &str) -> Result<(), Failure> {
        if self.log.iter().any(|line| line.contains(text)) {
            return Ok(());
        }
        self.until(text)
    }

    fn logs_within(&mut self, text: &str, seconds: u64) -> Result<bool, Failure> {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            match self.lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) => {
                    let found = line.contains(text);
                    self.log.push(line);
                    if found {
                        return Ok(true);
                    }
                }
                Err(RecvTimeoutError::Timeout) => return Ok(false),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(format!("the program ended:\n{}", self.log.join("\n")).into());
                }
            }
        }
    }

    /// Presses the keys until the program logs this. The first ones may come too early, because
    /// lists fill a little later than they appear.
    pub fn keys_until(&mut self, keys: &[&str], text: &str) -> Result<(), Failure> {
        for _ in 0..8 {
            self.keys(keys)?;
            if self.logs_within(text, 3)? {
                return Ok(());
            }
        }
        self.until(text)
    }

    /// Presses keys as a keyboard would, in the words of `wtype`.
    pub fn keys(&self, arguments: &[&str]) -> Result<(), Failure> {
        self.tool("wtype", arguments)
    }

    /// Types this into the palette and takes the first thing it finds.
    pub fn palette(&self, text: &str) -> Result<(), Failure> {
        let open = ["-k", "Escape", "-M", "ctrl", "-k", "k", "-m", "ctrl", "-s", "300"];
        self.keys(&[&open[..], &[text, "-s", "400", "-k", "Return", "-s", "300"]].concat())
    }

    fn tool(&self, name: &str, arguments: &[&str]) -> Result<(), Failure> {
        let status = self.command(name, arguments)?.status()?;
        if status.success() { Ok(()) } else { Err(format!("{name}: {status}").into()) }
    }

    /// A program that runs on this desktop.
    fn command(&self, name: &str, arguments: &[&str]) -> Result<Command, Failure> {
        let mut command = Command::new(name);
        command
            .args(arguments)
            .env("XDG_RUNTIME_DIR", &self.place)
            .env("WAYLAND_DISPLAY", socket(&self.place)?);
        Ok(command)
    }

    /// Asks the program itself, not the compositor, to end, and waits until it has.
    pub fn terminate(&mut self) -> Result<(), Failure> {
        let id = program(self.child.id()).ok_or("the program is not there")?;
        let status = Command::new("kill").arg(id.to_string()).status()?;
        if !status.success() {
            return Err(format!("kill: {status}").into());
        }
        self.ends()
    }

    /// Waits until the program has ended by itself, and the compositor with it.
    pub fn ends(&mut self) -> Result<(), Failure> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            match self.lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) => self.log.push(line),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => return self.until("the end"),
            }
        }
        let status = self.child.wait()?;
        if status.success() {
            return Ok(());
        }
        Err(format!("the program ended badly, {status}:\n{}", self.log.join("\n")).into())
    }

    /// Everything that it has logged and that was waited for.
    pub fn log(&self) -> String {
        self.log.join("\n")
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // `timeout` passes the signal on to the compositor, which ends the program.
        let _stopped = Command::new("kill").arg(self.child.id().to_string()).status();
        let _ended = self.child.wait();
        if let Some(keyboard) = &mut self.keyboard {
            let _gone = (keyboard.kill(), keyboard.wait());
        }
    }
}

/// The process of the program below another one.
fn program(above: u32) -> Option<u32> {
    let children = std::fs::read_to_string(format!("/proc/{above}/task/{above}/children")).ok()?;
    children.split_whitespace().filter_map(|id| id.parse().ok()).find_map(|id: u32| {
        let path = std::fs::read_link(format!("/proc/{id}/exe")).ok()?;
        match path.file_name() == Some(OsStr::new("wrike-client")) {
            true => Some(id),
            false => program(id),
        }
    })
}

/// The name of the compositor's socket.
fn socket(place: &Path) -> Result<String, Failure> {
    for entry in std::fs::read_dir(place)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.starts_with("wayland-") && !name.ends_with(".lock") {
            return Ok(name);
        }
    }
    Err("the compositor has no socket".into())
}
