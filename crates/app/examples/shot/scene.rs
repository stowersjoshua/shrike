//! What a scene file says.
//!
//! One step per line; `#` starts a comment; text with spaces goes in "double quotes".
//!
//! ```text
//! size 1440x900              # window size, before anything else
//! style dark                 # or light
//! contrast high
//! text-scale 1.5
//! density comfortable
//! start-theme FILE           # the user's theme file; FILE is in tests/golden/themes
//! account 3                  # somebody is signed in, with so many edits that Wrike lacks
//! answer refused             # to a token or to signing out: ok, never, or a name in stage.rs
//! outside "Operations"          # this space is a folder at the top of the account, in no space
//! first-sync my-work Harbor  # has not finished: only these have tasks; nothing: no spaces yet
//! download 40000 98000       # so many bytes of a file that is opened are here; it never goes on
//! new-version 9.8.7 "Text"   # can be installed, and this is new in it
//! uncertain                  # nobody knows whether a new task was created
//! no-dictionary              # for the language of the desktop
//! window sign-in             # instead of the main window: also running, slow, or a problem
//! kept 2                     # so many copies of old data that could not be opened
//!
//! open "Harbor Drone" gantt  # a folder in a view, or: my-work, recent, pending
//! task "Shoreline drift model"   # opens the detail pane
//!
//! click TARGET               # also: double-click, right-click, ctrl-click, shift-click
//! hover TARGET
//! drag TARGET TARGET         # press, move there in small steps, release
//! press TARGET               # the three parts of a drag, to take the picture in the middle
//! move TARGET
//! release
//! scroll TARGET 120          # wheel, in pixels; negative is up
//! type "text"
//! key ctrl+k                 # GTK names: Return, Escape, Left, F9, space, comma
//! sync offline               # or: idle, syncing 40, slow, sign-in, failed "what happened"
//! colleague "Shoreline drift model" start 2027-02-01  # changes it: also title, due, status
//! agent "Claude Code" asking  # the user has added it: reading, asking or trusted
//! agent-status "Shoreline drift model" "Done"  # the agent wants to change this
//! restart                    # after the window was closed, as by ctrl+q: starts again
//! wait 200                   # milliseconds; rarely needed, every step waits until all is drawn
//! theme FILE                 # replaces the theme file while the window is open, by renaming
//! theme-in-place FILE        # writes into the same file instead
//! theme-none                 # deletes it
//! expect-color accent ab12cd # what canvases draw with, soon after `theme`
//! expect TARGET              # fails if it is not on screen
//! expect-not TARGET
//! ```
//!
//! A TARGET is the name of a widget (`new-task`), a visible or accessible label
//! (`"My Work"`), something a canvas describes (`bar:"Shoreline drift model"`), or a point in the
//! window (`@120,40`). It means the middle, unless an offset from there follows after a space-free
//! `+`: `bar:"Shoreline drift model"+64,0`, `gantt+-200,30`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use mcp::Access;
use model::{DownloadProgress, NewVersion, SyncPhase};

use crate::stage::{FirstSync, Page};

#[derive(Clone, Debug)]
pub struct Scene {
    pub size: (i32, i32),
    pub dark: bool,
    pub high_contrast: bool,
    pub text_scale: f64,
    pub comfortable: bool,
    pub theme: Option<PathBuf>,
    /// How many edits signing out would lose, if somebody is signed in.
    pub account: Option<usize>,
    /// How many copies of old data are still there.
    pub kept: usize,
    pub answer: String,
    pub first_sync: Option<FirstSync>,
    /// The title of a space that is a folder in no space instead.
    pub outside: Option<String>,
    pub is_uncertain: bool,
    pub download: Option<DownloadProgress>,
    pub new_version: Option<NewVersion>,
    pub has_no_dictionary: bool,
    pub page: Option<Page>,
    pub steps: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Open(String, Option<String>),
    Task(String),
    Click(Target, Click),
    Hover(Target),
    Press(Target),
    Release,
    Scroll(Target, f64),
    Type(String),
    Key(String),
    Wait(u64),
    Expect(Target, bool),
    Theme(ThemeChange),
    ExpectColor(String, String),
    Sync(SyncPhase),
    /// Somebody else changes this task: which value, and the new one.
    Colleague(String, String, String),
    /// An agent of this name comes in.
    Agent(String, Access),
    /// It wants a task to have a status.
    AgentStatus(String, String),
    Restart,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ThemeChange {
    Rename(PathBuf),
    InPlace(PathBuf),
    Delete,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Click {
    pub right: bool,
    pub double: bool,
    pub modifier: Option<&'static str>,
}

/// A place on screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub what: What,
    pub offset: (f64, f64),
}

#[derive(Clone, Debug, PartialEq)]
pub enum What {
    /// A widget name or a label.
    Named(String),
    /// Kind and label of something drawn on a canvas.
    Part(String, String),
    Point,
}

/// The scenes in `tests/golden`, sorted.
pub fn names(root: &Path) -> Result<Vec<String>> {
    let folder = root.join("tests/golden");
    let mut names = Vec::new();
    for entry in std::fs::read_dir(&folder).with_context(|| format!("no {}", folder.display()))? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "scene") {
            names.extend(path.file_stem().map(|name| name.to_string_lossy().into_owned()));
        }
    }
    names.sort();
    Ok(names)
}

impl Scene {
    pub fn load(root: &Path, name: &str, before: &[String], after: &[String]) -> Result<Self> {
        let path = root.join("tests/golden").join(name).with_extension("scene");
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(_) => match name {
                "my-work" | "recent" | "pending" => format!("open {name}"),
                "table" | "board" | "gantt" | "calendar" => format!("open \"Harbor Drone\" {name}"),
                _ => bail!("there is no scene {name}; try --list, or write {}", path.display()),
            },
        };
        let lines = text.lines().chain(before.iter().chain(after).map(String::as_str));
        let mut scene = Self {
            size: (1440, 900),
            dark: false,
            high_contrast: false,
            text_scale: 1.0,
            comfortable: false,
            theme: None,
            account: None,
            kept: 0,
            answer: "ok".to_owned(),
            first_sync: None,
            outside: None,
            is_uncertain: false,
            download: None,
            new_version: None,
            has_no_dictionary: false,
            page: None,
            steps: Vec::new(),
        };
        for line in lines {
            scene
                .add(line, &root.join("tests/golden/themes"))
                .with_context(|| format!("in scene {name}: {line}"))?;
        }
        Ok(scene)
    }

    fn add(&mut self, line: &str, themes: &Path) -> Result<()> {
        let words = words(line)?;
        let Some((step, rest)) = words.split_first() else { return Ok(()) };
        let first = || rest.first().map(String::as_str).context("something is missing after this");
        let target =
            |at: usize| -> Result<Target> { Target::parse(rest.get(at).context("which widget?")?) };
        let click = |right, double, modifier| Click { right, double, modifier };
        let step = match step.as_str() {
            "size" => {
                let (width, height) = first()?.split_once('x').context("write it as 1440x900")?;
                self.size = (width.parse()?, height.parse()?);
                return Ok(());
            }
            "style" => {
                self.dark = match first()? {
                    "dark" => true,
                    "light" => false,
                    other => bail!("{other} is not a style"),
                };
                return Ok(());
            }
            "contrast" => {
                self.high_contrast = first()? == "high";
                return Ok(());
            }
            "text-scale" => {
                self.text_scale = first()?.parse()?;
                return Ok(());
            }
            "density" => {
                self.comfortable = first()? == "comfortable";
                return Ok(());
            }
            "start-theme" => {
                self.theme = Some(themes.join(first()?));
                return Ok(());
            }
            "account" => {
                self.account = Some(first()?.parse()?);
                return Ok(());
            }
            "kept" => {
                self.kept = first()?.parse()?;
                return Ok(());
            }
            "answer" => {
                first()?.clone_into(&mut self.answer);
                return Ok(());
            }
            "first-sync" => {
                self.first_sync = Some(match first()? {
                    "nothing" => FirstSync::Nothing,
                    _ => FirstSync::Only(rest.to_vec()),
                });
                return Ok(());
            }
            "outside" => {
                self.outside = Some(first()?.to_owned());
                return Ok(());
            }
            "download" => {
                let total = rest.get(1).context("how large is the file?")?.parse()?;
                self.download =
                    Some(DownloadProgress { done: first()?.parse()?, total: Some(total) });
                return Ok(());
            }
            "new-version" => {
                let summary = rest.get(1).context("what is new in it?")?.clone();
                self.new_version = Some(NewVersion { number: first()?.to_owned(), summary });
                return Ok(());
            }
            "uncertain" => {
                self.is_uncertain = true;
                return Ok(());
            }
            "no-dictionary" => {
                self.has_no_dictionary = true;
                return Ok(());
            }
            "window" => {
                self.page = Some(Page { name: first()?.to_owned() });
                return Ok(());
            }
            "theme" => Step::Theme(ThemeChange::Rename(themes.join(first()?))),
            "theme-in-place" => Step::Theme(ThemeChange::InPlace(themes.join(first()?))),
            "theme-none" => Step::Theme(ThemeChange::Delete),
            "expect-color" => {
                let color = rest.get(1).context("which color?")?;
                Step::ExpectColor(first()?.to_owned(), format!("#{color}"))
            }
            "open" => Step::Open(first()?.to_owned(), rest.get(1).cloned()),
            "task" => Step::Task(first()?.to_owned()),
            "click" => Step::Click(target(0)?, Click::default()),
            "double-click" => Step::Click(target(0)?, click(false, true, None)),
            "right-click" => Step::Click(target(0)?, click(true, false, None)),
            "ctrl-click" => Step::Click(target(0)?, click(false, false, Some("ctrl"))),
            "shift-click" => Step::Click(target(0)?, click(false, false, Some("shift"))),
            "hover" | "move" => Step::Hover(target(0)?),
            "press" => Step::Press(target(0)?),
            "release" => Step::Release,
            "drag" => {
                let to = target(1)?;
                self.steps.extend([Step::Press(target(0)?), Step::Hover(to)]);
                Step::Release
            }
            "scroll" => Step::Scroll(target(0)?, rest.get(1).context("how far?")?.parse()?),
            "type" => Step::Type(rest.join(" ")),
            "key" => Step::Key(first()?.to_owned()),
            "sync" => Step::Sync(match first()? {
                "idle" => SyncPhase::Idle,
                "offline" => SyncPhase::Offline,
                "sign-in" => SyncPhase::NeedsSignIn,
                "slow" => SyncPhase::Throttled,
                "syncing" => {
                    let done = rest.get(1).context("how many percent?")?.parse()?;
                    SyncPhase::Syncing { done, total: Some(100) }
                }
                "failed" => {
                    SyncPhase::Failed { message: rest.get(1).context("what happened?")?.clone() }
                }
                other => bail!("{other} is not a state of the sync"),
            }),
            "colleague" => {
                let word = |at: usize| rest.get(at).cloned().context("write: task, value, new one");
                Step::Colleague(word(0)?, word(1)?, word(2)?)
            }
            "agent" => {
                let access = match rest.get(1).map(String::as_str) {
                    Some("reading") => Access::default(),
                    Some("asking") => Access::asking(),
                    Some("trusted") => Access::trusted(),
                    _ => bail!("write what it may do: reading, asking or trusted"),
                };
                Step::Agent(first()?.to_owned(), access)
            }
            "agent-status" => {
                let status = rest.get(1).context("which status?")?;
                Step::AgentStatus(first()?.to_owned(), status.clone())
            }
            "restart" => Step::Restart,
            "wait" => Step::Wait(first()?.parse()?),
            "expect" => Step::Expect(target(0)?, true),
            "expect-not" => Step::Expect(target(0)?, false),
            other => bail!("unknown step {other}"),
        };
        self.steps.push(step);
        Ok(())
    }
}

impl Target {
    pub fn parse(text: &str) -> Result<Self> {
        if let Some(point) = text.strip_prefix('@') {
            return Ok(Self { what: What::Point, offset: pair(point)? });
        }
        // Labels may contain a plus sign, so the end must look like two numbers.
        let (text, offset) = match text.rsplit_once('+') {
            Some((before, end)) if !before.is_empty() => match pair(end) {
                Ok(offset) => (before, offset),
                Err(_) => (text, (0.0, 0.0)),
            },
            _ => (text, (0.0, 0.0)),
        };
        let what = match text.split_once(':') {
            Some((kind, label)) if kind.chars().all(|c| c.is_ascii_lowercase() || c == '-') => {
                What::Part(kind.into(), label.into())
            }
            _ => What::Named(text.into()),
        };
        Ok(Self { what, offset })
    }
}

fn pair(text: &str) -> Result<(f64, f64)> {
    let (x, y) = text.split_once(',').context("write a point as 120,40")?;
    Ok((x.parse()?, y.parse()?))
}

/// Splits at spaces outside of double quotes, and drops the quotes and the comment.
fn words(line: &str) -> Result<Vec<String>> {
    let (mut words, mut word, mut quoted, mut any) = (Vec::new(), String::new(), false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            '#' if !quoted && word.is_empty() => break,
            c if c.is_whitespace() && !quoted => {
                if any || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                    any = false;
                }
            }
            c => word.push(c),
        }
    }
    if quoted {
        bail!("a closing quote is missing");
    }
    if any || !word.is_empty() {
        words.push(word);
    }
    Ok(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_keep_words_together() -> Result<()> {
        assert_eq!(words(r#"open "Harbor Drone" gantt # why"#)?, ["open", "Harbor Drone", "gantt"]);
        assert_eq!(words(r#"click bar:"Sonar port"+4,0"#)?, ["click", "bar:Sonar port+4,0"]);
        assert!(words(r#"type "x"#).is_err());
        Ok(())
    }

    #[test]
    fn targets_have_offsets() -> Result<()> {
        let target = Target::parse("bar:Sonar port+-64,2")?;
        assert_eq!(target.what, What::Part("bar".into(), "Sonar port".into()));
        assert_eq!(target.offset, (-64.0, 2.0));
        assert_eq!(Target::parse("C++ port")?.what, What::Named("C++ port".into()));
        assert_eq!(Target::parse("@3,4")?.offset, (3.0, 4.0));
        Ok(())
    }
}
