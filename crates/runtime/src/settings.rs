//! Where things are, and what to talk to.

use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use api::{Host, Timeouts};
use spelling::Places;

use crate::AccountError;
use crate::secrets::TokenText;

/// Points the application at the simulator, for example `http://127.0.0.1:8765`.
const SIMULATOR: &str = "SHRIKE_SIM";
/// The token of the simulator, if it is not the usual one.
const SIMULATOR_TOKEN: &str = "SHRIKE_SIM_TOKEN";

/// How many bytes of files to keep until the user chooses. As much as one person's files of four
/// years take.
const CACHE_LIMIT: u64 = 500_000_000;
/// Where the latest version is that can be installed.
const RELEASES: &str = "https://api.github.com/repos/stowersjoshua/shrike/releases/latest";
const GLANCE: Duration = Duration::from_secs(3600);

/// Where a message bus is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum Bus {
    /// The one of this session or computer.
    #[default]
    Usual,
    /// A private one, for tests.
    At(String),
    /// Act as if there were none.
    None,
}

/// How long to wait for the keyring, and then until it is asked again.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Patience {
    /// For answers of the service itself, not of the user.
    pub answer: Duration,
    /// After the first time that it could not be asked.
    pub pause: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self { answer: Duration::from_secs(20), pause: Duration::from_secs(30) }
    }
}

/// Everything about the surroundings that the runtime does not decide itself.
///
/// The application takes [`Settings::from_env`]. Tests take [`Settings::in_dir`], which touches
/// nothing outside a directory: no keyring, no message bus.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Accounts with their databases. Not to be lost: it holds edits that Wrike does not have.
    pub(crate) data: PathBuf,
    pub(crate) cache: PathBuf,
    pub(crate) state: PathBuf,
    pub(crate) simulator: Option<Simulator>,
    /// Whether a server on this computer may be used as if it were Wrike.
    pub(crate) allows_loopback: bool,
    /// Has the keyring.
    pub(crate) session_bus: Bus,
    /// Tells about the network and about sleep.
    pub(crate) system_bus: Bus,
    pub(crate) keyring: Patience,
    pub(crate) cache_limit: u64,
    /// How often to see whether a day has passed since old files were deleted.
    pub(crate) glance: Duration,
    /// Whom to ask for the latest version. The simulator and tests ask nobody.
    pub(crate) releases: Option<String>,
    /// Dictionaries, and the languages to check.
    pub(crate) spelling: Places,
    pub(crate) timeouts: Timeouts,
}

/// A fake Wrike on this computer. Its token is no secret, so no keyring is needed.
#[derive(Clone, Debug)]
pub(crate) struct Simulator {
    pub address: String,
    pub token: TokenText,
}

impl Settings {
    /// The directories of the desktop, and `SHRIKE_SIM` for trying things without an account:
    ///
    /// ```text
    /// cargo run -p sim --features http &
    /// SHRIKE_SIM=http://127.0.0.1:8765 shrike
    /// ```
    ///
    /// Data of the simulator is kept apart from that of real accounts.
    pub fn from_env() -> Result<Self, AccountError> {
        let simulator = env::var(SIMULATOR).ok().filter(|address| !address.is_empty());
        let name = if simulator.is_some() { "shrike-sim" } else { "shrike" };
        let home = env::home_dir().filter(|home| home.is_absolute());
        let place = |variable: &str, default: &str| {
            let given = env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute());
            given.or_else(|| Some(home.as_ref()?.join(default))).map(|path| path.join(name))
        };
        let settings = Self {
            spelling: spelling_places(home.as_deref()).ok_or(AccountError::NoHome)?,
            data: place("XDG_DATA_HOME", ".local/share").ok_or(AccountError::NoHome)?,
            cache: place("XDG_CACHE_HOME", ".cache").ok_or(AccountError::NoHome)?,
            state: place("XDG_STATE_HOME", ".local/state").ok_or(AccountError::NoHome)?,
            simulator: None,
            allows_loopback: false,
            session_bus: Bus::Usual,
            system_bus: Bus::Usual,
            keyring: Patience::default(),
            cache_limit: CACHE_LIMIT,
            glance: GLANCE,
            releases: Some(RELEASES.to_owned()),
            timeouts: Timeouts::default(),
        };
        match simulator {
            Some(address) => {
                let settings = Self { releases: None, ..settings };
                let token = env::var(SIMULATOR_TOKEN).unwrap_or_else(|_| "sim-token".to_owned());
                settings.with_simulator(&address, &token)
            }
            None => Ok(settings),
        }
    }

    /// Everything below one directory, and no message bus.
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            data: dir.join("data"),
            cache: dir.join("cache"),
            state: dir.join("state"),
            simulator: None,
            allows_loopback: false,
            session_bus: Bus::None,
            system_bus: Bus::None,
            keyring: Patience::default(),
            cache_limit: CACHE_LIMIT,
            glance: GLANCE,
            releases: None,
            spelling: Places {
                dictionaries: vec![dir.join("hunspell")],
                learned: dir.join("enchant"),
                languages: vec!["en_US".to_owned()],
            },
            timeouts: Timeouts::default(),
        }
    }

    /// Uses a simulator on this computer and its token instead of a keyring. Refuses any address
    /// that could be somewhere else.
    pub fn with_simulator(mut self, address: &str, token: &str) -> Result<Self, AccountError> {
        // `Host` accepts plain HTTP only for loopback addresses.
        if !address.starts_with("http://") || address.parse::<Host>().is_err() {
            return Err(AccountError::Storage(format!(
                "{SIMULATOR} must be the address of a simulator on this computer, such as \
                 http://127.0.0.1:8765"
            )));
        }
        self.simulator =
            Some(Simulator { address: address.to_owned(), token: TokenText::new(token) });
        self.allows_loopback = true;
        Ok(self)
    }

    /// For testing accounts and the keyring with the simulator.
    #[cfg(test)]
    pub(crate) fn with_loopback(mut self) -> Self {
        self.allows_loopback = true;
        self
    }

    /// For testing a keyring that does not answer.
    #[cfg(test)]
    pub(crate) fn with_patience(mut self, answer: Duration, pause: Duration) -> Self {
        self.keyring = Patience { answer, pause };
        self
    }

    /// Which buses to use for the keyring, and for news about network and sleep.
    pub fn with_buses(mut self, session: Bus, system: Bus) -> Self {
        (self.session_bus, self.system_bus) = (session, system);
        self
    }

    /// For testing what happens once a day.
    #[cfg(test)]
    pub(crate) fn with_glance(mut self, glance: Duration) -> Self {
        self.glance = glance;
        self
    }

    /// For testing with a server that knows versions.
    #[cfg(test)]
    pub(crate) fn with_releases(mut self, address: &str) -> Self {
        self.releases = Some(address.to_owned());
        self
    }

    /// How many bytes of files to keep until the user chooses something else. 500 MB if not set.
    pub fn with_cache_limit(mut self, bytes: u64) -> Self {
        self.cache_limit = bytes;
        self
    }

    /// How long requests may take.
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }
}

/// Those of the user come before those of the system, as in other programs.
fn spelling_places(home: Option<&Path>) -> Option<Places> {
    let absolute = |path: &PathBuf| path.is_absolute();
    let user = |variable: &str, default: &str| {
        let given = env::var_os(variable).map(PathBuf::from).filter(absolute);
        given.or_else(|| Some(home?.join(default)))
    };
    let system = env::var_os("XDG_DATA_DIRS").filter(|value| !value.is_empty());
    let system = system.unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    let folders = user("XDG_DATA_HOME", ".local/share").into_iter();
    let folders = folders.chain(env::split_paths(&system).filter(absolute));
    Some(Places {
        dictionaries: folders.map(|folder| folder.join("hunspell")).collect(),
        learned: user("XDG_CONFIG_HOME", ".config")?.join("enchant"),
        languages: spelling::languages(|name| env::var(name).ok()),
    })
}
