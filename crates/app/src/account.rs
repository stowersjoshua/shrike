//! The account that is signed in, as far as the interface needs to know it.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use model::Backend;
use runtime::{AccountError, Accounts, Later, LocalBackend};

/// Whose data this is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub company: String,
    /// The server, such as `app-eu.wrike.com`.
    pub host: String,
}

impl std::fmt::Display for Person {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.company.as_str() {
            "" => f.write_str(&self.name),
            company => write!(f, "{} at {company}", self.name),
        }
    }
}

/// Signing in and out. The real one is [`LocalAccount`]; pictures use an invented one.
pub trait Account {
    /// `None` if nobody is signed in.
    fn person(&self) -> Option<Person>;

    /// What to suggest as the address to somebody who signs in for the first time.
    fn usual_address(&self) -> String {
        "www.wrike.com".to_owned()
    }

    /// Signs in, or goes on with a new token for the same person. Works on even if the answer is
    /// dropped.
    fn connect(&self, address: String, token: String) -> Later<Arc<dyn Backend>>;

    /// Edits that signing out would lose.
    fn unsent(&self) -> usize;

    /// Removes everything of the account from this computer.
    fn sign_out(&self) -> Later<()>;

    /// Where data is that could not be opened. Signing out does not remove it.
    fn kept_aside(&self) -> Later<Vec<PathBuf>>;

    /// Waits until everything is saved, and ends.
    fn close(&self) -> Later<()>;
}

/// The account of the runtime.
#[derive(Clone, Debug)]
pub struct LocalAccount {
    accounts: Accounts,
    /// Knows how many edits were not sent.
    backend: Arc<Mutex<Option<LocalBackend>>>,
    /// The address of the simulator. Then nothing else may ever be asked: what is tried out there
    /// must not reach Wrike, whatever is typed.
    simulator: Option<String>,
}

impl LocalAccount {
    pub fn new(
        accounts: Accounts,
        backend: Option<LocalBackend>,
        simulator: Option<String>,
    ) -> Self {
        Self { accounts, backend: Arc::new(Mutex::new(backend)), simulator }
    }
}

impl Account for LocalAccount {
    fn person(&self) -> Option<Person> {
        let account = self.accounts.account()?;
        Some(Person { name: account.user, company: account.name, host: account.host })
    }

    fn usual_address(&self) -> String {
        self.simulator.clone().unwrap_or_else(|| "www.wrike.com".to_owned())
    }

    fn connect(&self, address: String, token: String) -> Later<Arc<dyn Backend>> {
        if self.simulator.as_ref().is_some_and(|simulator| *simulator != address) {
            return Box::pin(std::future::ready(Err(AccountError::Address)));
        }
        let connecting = self.accounts.connect(address, token);
        let place = self.backend.clone();
        Box::pin(async move {
            let backend = connecting.await?;
            *place.lock().unwrap_or_else(PoisonError::into_inner) = Some(backend.clone());
            Ok(Arc::new(backend) as Arc<dyn Backend>)
        })
    }

    fn unsent(&self) -> usize {
        let backend = self.backend.lock().unwrap_or_else(PoisonError::into_inner);
        backend.as_ref().map_or(0, LocalBackend::unsent)
    }

    fn sign_out(&self) -> Later<()> {
        self.accounts.sign_out()
    }

    fn kept_aside(&self) -> Later<Vec<PathBuf>> {
        self.accounts.kept_aside()
    }

    fn close(&self) -> Later<()> {
        self.accounts.close()
    }
}
