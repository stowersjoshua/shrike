//! Where things are, and what to talk to.

use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;

use api::{Host, Timeouts};

use crate::AccountError;
use crate::secrets::TokenText;

/// Points the application at the simulator, for example `http://127.0.0.1:8765`.
const SIMULATOR: &str = "WRIKE_CLIENT_SIM";
/// The token of the simulator, if it is not the usual one.
const SIMULATOR_TOKEN: &str = "WRIKE_CLIENT_SIM_TOKEN";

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
    pub(crate) timeouts: Timeouts,
}

/// A fake Wrike on this computer. Its token is no secret, so no keyring is needed.
#[derive(Clone, Debug)]
pub(crate) struct Simulator {
    pub address: String,
    pub token: TokenText,
}

impl Settings {
    /// The directories of the desktop, and `WRIKE_CLIENT_SIM` for trying things without an account:
    ///
    /// ```text
    /// cargo run -p sim --features http &
    /// WRIKE_CLIENT_SIM=http://127.0.0.1:8765 wrike-client
    /// ```
    ///
    /// Data of the simulator is kept apart from that of real accounts.
    pub fn from_env() -> Result<Self, AccountError> {
        let simulator = env::var(SIMULATOR).ok().filter(|address| !address.is_empty());
        let name = if simulator.is_some() { "wrike-client-sim" } else { "wrike-client" };
        let home = env::home_dir().filter(|home| home.is_absolute());
        let place = |variable: &str, default: &str| {
            let given = env::var_os(variable).map(PathBuf::from).filter(|path| path.is_absolute());
            given.or_else(|| Some(home.as_ref()?.join(default))).map(|path| path.join(name))
        };
        let settings = Self {
            data: place("XDG_DATA_HOME", ".local/share").ok_or(AccountError::NoHome)?,
            cache: place("XDG_CACHE_HOME", ".cache").ok_or(AccountError::NoHome)?,
            state: place("XDG_STATE_HOME", ".local/state").ok_or(AccountError::NoHome)?,
            simulator: None,
            allows_loopback: false,
            session_bus: Bus::Usual,
            system_bus: Bus::Usual,
            keyring: Patience::default(),
            cache_limit: 1 << 30,
            timeouts: Timeouts::default(),
        };
        match simulator {
            Some(address) => {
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
            cache_limit: 1 << 30,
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

    /// How many bytes of downloaded files to keep. 1 GiB if not set.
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
