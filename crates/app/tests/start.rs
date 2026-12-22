//! Starts the real program in a headless compositor. The screenshot tool has a `main` of its own,
//! so nothing else would notice that this one is broken.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

type Failure = Box<dyn std::error::Error>;

/// The program on a desktop with nothing but a compositor: no session bus, no portals and no
/// support for screen readers.
struct Desktop {
    home: PathBuf,
    child: Child,
    lines: Receiver<String>,
    log: Vec<String>,
}

impl Desktop {
    fn start(name: &str) -> Result<Self, Failure> {
        let home = std::env::temp_dir().join(format!("wrike-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&home)?;
        let mut permissions = std::fs::metadata(&home)?.permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o700);
        std::fs::set_permissions(&home, permissions)?;

        let mut child = Command::new("timeout")
            .args(["60", "cage", "--", env!("CARGO_BIN_EXE_wrike-client"), "--demo"])
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            // The other tests turn it off, which hides what goes wrong without a bus for it.
            .env_remove("GTK_A11Y")
            .env_remove("AT_SPI_BUS_ADDRESS")
            .env("XDG_RUNTIME_DIR", &home)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &home)
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("GDK_BACKEND", "wayland")
            .env("GDK_DEBUG", "no-portals")
            .env("GSETTINGS_BACKEND", "memory")
            .env("GSK_RENDERER", "cairo")
            .env("RUST_LOG", "wrike_client=debug,ui_kit=trace")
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
        Ok(Self { home, child, lines, log: Vec::new() })
    }

    /// Waits until the program logs this. Fails if it ends before that.
    fn until(&mut self, text: &str) -> Result<(), Failure> {
        if self.logs_within(text, 20)? {
            return Ok(());
        }
        Err(format!("no \"{text}\" from the program:\n{}", self.log.join("\n")).into())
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
    fn keys_until(&mut self, keys: &[&str], text: &str) -> Result<(), Failure> {
        for _ in 0..8 {
            self.keys(keys)?;
            if self.logs_within(text, 3)? {
                return Ok(());
            }
        }
        self.until(text)
    }

    /// Presses keys as a keyboard would.
    fn keys(&self, arguments: &[&str]) -> Result<(), Failure> {
        let status = Command::new("wtype")
            .args(arguments)
            .env("XDG_RUNTIME_DIR", &self.home)
            .env("WAYLAND_DISPLAY", socket(&self.home)?)
            .status()?;
        if status.success() { Ok(()) } else { Err(format!("wtype: {status}").into()) }
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        // `timeout` passes the signal on to the compositor, which ends the program.
        let _stopped = Command::new("kill").arg(self.child.id().to_string()).status();
        let _ended = self.child.wait();
        let _removed = std::fs::remove_dir_all(&self.home);
    }
}

/// The name of the compositor's socket.
fn socket(home: &Path) -> Result<String, Failure> {
    for entry in std::fs::read_dir(home)? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        if name.starts_with("wayland-") && !name.ends_with(".lock") {
            return Ok(name);
        }
    }
    Err("the compositor has no socket".into())
}

#[test]
fn the_demo_draws_its_first_frame() -> Result<(), Failure> {
    Desktop::start("frame")?.until("first frame")
}

/// GTK crashes on an announcement for screen readers if there is no bus for them, and every view
/// makes some. Toasts make their own.
#[test]
fn every_view_works_without_a_bus_for_screen_readers() -> Result<(), Failure> {
    let mut desktop = Desktop::start("bus")?;
    desktop.until("first frame")?;
    // My Work: completing a task shows a toast.
    desktop.keys_until(&["-k", "Down", "-k", "x"], "a toast")?;
    // A folder in the calendar and as a plan. Both say where the cursor went.
    let go_to = ["-k", "Escape", "-M", "ctrl", "-k", "k", "-m", "ctrl", "harbor drone"];
    let open = ["-s", "300", "-k", "Return", "-s", "300", "-M", "ctrl", "-k", "5", "-m", "ctrl"];
    let step = ["-s", "300", "-k", "Down"];
    desktop.keys_until(&[&go_to[..], &open[..], &step[..]].concat(), "CalendarCanvas")?;
    let plan = ["-M", "ctrl", "-k", "4", "-m", "ctrl", "-s", "300", "-k", "Down"];
    desktop.keys_until(&plan, "GanttCanvas")?;
    // It is still there to answer.
    desktop.keys_until(&["-k", "Down"], "GanttCanvas")
}
