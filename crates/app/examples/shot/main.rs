//! Draws scenes of the application without a desktop, and compares them with accepted images.
//!
//! Use it as `cargo xtask shot` and `cargo xtask golden`. It starts a headless compositor for each
//! scene, runs the real window in it, sends real pointer and key events, and takes a picture.

mod golden;
mod input;
mod run;
mod scene;
mod stage;
mod tree;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result, bail};
use gtk::glib::LogLevel;
use tracing_subscriber::filter::{EnvFilter, LevelFilter};

const HELP: &str = "\
Usage: shot <scene> [options]        draw one scene
       shot --list                   name all scenes
       golden [scene...] [--accept]  compare all scenes with tests/golden, or accept them

Options for shot:
  --size 1440x900     window size
  --style light|dark
  --contrast high
  --text-scale 1.5    like the system's large text setting
  --density comfortable
  --theme file.css    a user theme file
  --do 'steps'        more steps, separated by ';', such as 'key ctrl+k; type drift'
  --out file.png      default: target/shots/<scene>.png, with the widget tree in a .txt file

RUST_LOG=ui_gantt=debug also prints what a crate logs, from the start.

Without a file for the scene, the name may also be a page: my-work, table, board, gantt, calendar.
Scenes are in tests/golden/*.scene; crates/app/examples/shot/scene.rs explains the steps.
";

/// Tells the process that it runs inside the compositor.
const INSIDE: &str = "WRIKE_CLIENT_SHOT_INSIDE";

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let result =
        if std::env::var_os(INSIDE).is_some() { inside(&arguments) } else { outside(&arguments) };
    match result {
        Ok(code) => code,
        Err(error) => {
            say(&format!("error: {error:#}"));
            ExitCode::FAILURE
        }
    }
}

/// Prints a line; there is nobody to tell if that fails.
pub fn say(text: &str) {
    let _written = writeln!(std::io::stdout(), "{text}");
}

pub fn root() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors().nth(2).unwrap_or(here).to_owned()
}

fn outside(arguments: &[String]) -> Result<ExitCode> {
    match arguments.first().map(String::as_str) {
        None | Some("--help" | "-h") => {
            say(HELP.trim_end());
            Ok(ExitCode::SUCCESS)
        }
        Some("--list") => {
            for name in scene::names(&root())? {
                say(&name);
            }
            Ok(ExitCode::SUCCESS)
        }
        Some("golden") => golden::run(&arguments[1..]),
        Some(_) => {
            let job = Job::parse(arguments)?;
            job.scene()?;
            job.run()?;
            for path in [&job.out, &job.out.with_extension("txt")] {
                say(&path.display().to_string());
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn inside(arguments: &[String]) -> Result<ExitCode> {
    // The toolkit reports wrong use this way. It is a bug, so it fails the picture.
    gtk::glib::log_set_default_handler(|domain, level, message| {
        let serious = matches!(level, LogLevel::Error | LogLevel::Critical);
        let mut text = format!("{}: {message}", domain.unwrap_or("glib"));
        if serious {
            let trace = std::backtrace::Backtrace::force_capture();
            text = format!("CRITICAL {text}\n{trace}");
        }
        if serious || level == LogLevel::Warning {
            let _written = writeln!(std::io::stderr(), "{text}");
        }
        if serious {
            std::process::exit(1);
        }
    });
    // Only what is asked for: some scenes break something on purpose, which would be a warning.
    let wanted = EnvFilter::builder().with_default_directive(LevelFilter::OFF.into());
    tracing_subscriber::fmt()
        .with_env_filter(wanted.from_env_lossy())
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .without_time()
        .init();
    let job = Job::parse(arguments)?;
    run::run(&job)?;
    Ok(ExitCode::SUCCESS)
}

/// One picture to take.
#[derive(Clone, Debug)]
pub struct Job {
    pub name: String,
    pub out: PathBuf,
    pub theme: Option<PathBuf>,
    /// Lines that are run after the scene's own, from the options.
    pub before: Vec<String>,
    pub after: Vec<String>,
}

impl Job {
    pub fn new(name: &str, out: PathBuf) -> Self {
        let name = name.to_owned();
        Self { name, out, theme: None, before: Vec::new(), after: Vec::new() }
    }

    fn parse(arguments: &[String]) -> Result<Self> {
        let mut arguments = arguments.iter();
        let name = arguments.next().context("which scene?")?;
        let mut job = Self::new(name, PathBuf::new());
        let mut out = None;
        let mut suffix = String::new();
        while let Some(option) = arguments.next() {
            let value = arguments.next().with_context(|| format!("{option} needs a value"))?;
            match option.as_str() {
                "--size" | "--style" | "--contrast" | "--text-scale" | "--density" => {
                    job.before.push(format!("{} {value}", &option[2..]));
                    suffix.push('-');
                    suffix.push_str(value);
                }
                "--theme" => job.theme = Some(std::path::absolute(value)?),
                "--do" => job.after.extend(value.split(';').map(|step| step.trim().to_owned())),
                "--out" => out = Some(std::path::absolute(value)?),
                _ => bail!("unknown option {option}\n\n{HELP}"),
            }
        }
        job.out = out.unwrap_or_else(|| root().join(format!("target/shots/{name}{suffix}.png")));
        Ok(job)
    }

    pub fn scene(&self) -> Result<scene::Scene> {
        scene::Scene::load(&root(), &self.name, &self.before, &self.after)
    }

    fn arguments(&self) -> Vec<String> {
        let mut arguments = vec![self.name.clone()];
        for line in &self.before {
            if let Some((option, value)) = line.split_once(' ') {
                arguments.extend([format!("--{option}"), value.to_owned()]);
            }
        }
        if let Some(theme) = &self.theme {
            arguments.extend(["--theme".into(), theme.display().to_string()]);
        }
        if !self.after.is_empty() {
            arguments.extend(["--do".into(), self.after.join(";")]);
        }
        arguments.extend(["--out".into(), self.out.display().to_string()]);
        arguments
    }

    /// Runs this program again inside its own compositor and waits for the picture. Returns what
    /// GTK complained about.
    pub fn run(&self) -> Result<Vec<String>> {
        if let Some(folder) = self.out.parent() {
            std::fs::create_dir_all(folder)?;
        }
        for old in [self.out.clone(), self.out.with_extension("txt")] {
            if old.exists() {
                std::fs::remove_file(old)?;
            }
        }
        let place = Scratch::new()?;
        let mut command = Command::new("timeout");
        command
            .args(["--kill-after=5", "60", "cage", "--"])
            .arg(std::env::current_exe()?)
            .args(self.arguments())
            .env(INSIDE, "1")
            // Nothing of the desktop may leak in, neither windows nor settings.
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("DISPLAY")
            .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
            .env("XDG_RUNTIME_DIR", &place.0)
            .env("XDG_CONFIG_HOME", place.0.join("config"))
            .env("XDG_CACHE_HOME", place.0.join("cache"))
            .env("XDG_DATA_HOME", place.0.join("data"))
            .env("HOME", &place.0)
            .env("WLR_BACKENDS", "headless")
            .env("WLR_RENDERER", "pixman")
            .env("WLR_LIBINPUT_NO_DEVICES", "1")
            .env("GDK_BACKEND", "wayland")
            .env("GSK_RENDERER", "cairo")
            .env("GDK_DEBUG", "no-portals,default-settings")
            .env("GTK_A11Y", "none")
            .env("GIO_USE_VFS", "local")
            .env("GSETTINGS_BACKEND", "memory")
            .env("LANG", "C.UTF-8")
            .env("LC_ALL", "C.UTF-8")
            .env("TZ", "UTC")
            .stdin(Stdio::null());
        let scene = self.scene()?;
        if scene.high_contrast {
            command.env("ADW_DEBUG_HIGH_CONTRAST", "1");
        }
        let output = command.output().context("could not start cage; run this with ./dev/run")?;
        let log = String::from_utf8_lossy(&output.stderr);
        // The compositor explains at length that there is no graphics card.
        let log: Vec<_> =
            log.lines().filter(|l| !l.trim().is_empty() && !l.starts_with("00:00:")).collect();
        if !output.status.success() || !self.out.exists() {
            bail!(
                "scene {} failed ({})\n{}\n{}",
                self.name,
                output.status,
                String::from_utf8_lossy(&output.stdout).trim(),
                log.join("\n")
            );
        }
        if !log.is_empty() {
            say(&format!("{}: {}", self.name, log.join("\n")));
        }
        // GTK writes these itself, past the handler for messages that `inside` sets.
        let complaint = |l: &&&str| l.contains("-WARNING **") || l.contains("-CRITICAL **");
        Ok(log.iter().filter(complaint).map(|l| (*l).to_owned()).collect())
    }
}

/// A private folder for sockets and settings, removed at the end.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Result<Self> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("wrike-client-shot-{}-{number}", std::process::id());
        // Short on purpose: socket paths are limited to about a hundred characters.
        let path = std::env::temp_dir().join(name);
        for folder in ["", "config", "cache", "data"] {
            std::fs::create_dir_all(path.join(folder))?;
        }
        let mut permissions = std::fs::metadata(&path)?.permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o700);
        std::fs::set_permissions(&path, permissions)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // Leftovers in the temporary folder are harmless.
        let _removed = std::fs::remove_dir_all(&self.0);
    }
}
