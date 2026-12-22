//! Signing in and out, and starting with the account that is there.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use api::request::ContactQuery;
use api::{Client, Host, Reply, Request, Token, wire};
use serde::{Deserialize, Serialize};
use store::Store;
use tokio::runtime::{Builder, Handle, Runtime};

use crate::answer::{Later, later};
use crate::backend::{LocalBackend, Place};
use crate::disk::Lock;
use crate::engine::Maker;
use crate::secrets::{self, Prompt, Secrets, TokenText, Unlocked};
use crate::settings::Settings;
use crate::working::Working;
use crate::writer::{Command, Connector};
use crate::{AccountError, disk, rescue};

pub(crate) const ABOUT: &str = "account.json";
/// Its presence means that the user signed out and that everything next to it must go.
pub(crate) const LEAVING: &str = "signed-out";
/// Its presence means that the account has no database yet, so that none is missing.
pub(crate) const FRESH: &str = "no-data-yet";

/// What the start of the runtime found.
#[derive(Debug)]
pub enum Start {
    /// Another process has the data. Raise its window and end.
    AlreadyRunning,
    /// Nobody is signed in: ask for an address and a token, and call [`Accounts::connect`].
    SignedOut(Accounts),
    Ready(Accounts, LocalBackend),
}

/// The account that is signed in. There is at most one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    /// The server, such as `app-eu.wrike.com`.
    pub host: String,
    /// The person.
    pub user: String,
    /// The company.
    pub name: String,
    /// Names the directories and the entry in the keyring.
    pub(crate) key: String,
}

/// Signs in and out. Clones are the same thing. Keep one as long as the application runs.
#[derive(Clone)]
pub struct Accounts(Arc<Core>);

struct Core {
    settings: Settings,
    secrets: Secrets,
    maker: Box<dyn Fn() -> Maker + Send + Sync>,
    /// Keeps other processes out. `None` once the application is about to end.
    lock: Mutex<Option<Arc<Lock>>>,
    runtime: Option<Runtime>,
    open: Mutex<Option<(Account, LocalBackend)>>,
    /// One change at a time.
    turn: Arc<tokio::sync::Mutex<()>>,
    /// Changes that are going on. They may wait for the user and the keyring, but not after
    /// closing, because another process can have the account then.
    changes: Arc<Working>,
}

impl fmt::Debug for Accounts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Without names.
        f.debug_struct("Accounts").field("is_open", &self.open().is_some()).finish()
    }
}

/// Starts everything. Returns at once; the answer comes when the local data can be read, without
/// waiting for the keyring or the network.
///
/// Await the answer on the GTK main context, as with a [`model::Reply`].
pub fn start(settings: Settings) -> Later<Start> {
    start_with(settings, || Maker::new(crate::engine::Missing::default))
}

pub(crate) fn start_with(
    settings: Settings,
    maker: impl Fn() -> Maker + Send + Sync + 'static,
) -> Later<Start> {
    in_thread(move || begin(settings, Box::new(maker)))
}

/// For work that comes before the runtime exists.
pub(crate) fn in_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, AccountError> + Send + 'static,
) -> Later<T> {
    let (answer, reply) = later();
    match thread::Builder::new().name("start".to_owned()).spawn(move || answer.give(work())) {
        Ok(_) => reply,
        Err(error) => Box::pin(std::future::ready(Err(error.into()))),
    }
}

fn begin(
    settings: Settings,
    maker: Box<dyn Fn() -> Maker + Send + Sync>,
) -> Result<Start, AccountError> {
    secrets::keep_out_of_core_dumps();
    disk::private_dir(&settings.data)?;
    let lock = disk::lock(&settings.data.join("lock"))?;
    let Some(lock) = lock else { return Ok(Start::AlreadyRunning) };
    let runtime = Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("network")
        .enable_all()
        .build()?;
    let handle = runtime.handle().clone();
    let accounts = Accounts(Arc::new(Core {
        secrets: Secrets::new(&settings),
        settings,
        maker,
        lock: Mutex::new(Some(Arc::new(lock))),
        runtime: Some(runtime),
        open: Mutex::default(),
        turn: Arc::default(),
        changes: Arc::default(),
    }));
    handle.block_on(accounts.resume())
}

impl Accounts {
    /// Who is signed in. Cheap.
    pub fn account(&self) -> Option<Account> {
        self.open().as_ref().map(|(account, _)| account.clone())
    }

    /// Checks the address and the token with Wrike, and only if they work keeps the token in the
    /// keyring and opens the account.
    ///
    /// `host` is what the user typed or pasted, such as `www.wrike.com` or a link to a task.
    ///
    /// Also the way back after [`model::SyncPhase::NeedsSignIn`]: with a new token of the same
    /// person, the open backend goes on with it, and is the one that is returned. A token of
    /// somebody else gives [`AccountError::OtherAccount`].
    pub fn connect(&self, host: String, token: String) -> Later<LocalBackend> {
        let this = self.clone();
        // At once, so that it is cleared also if this is never carried out.
        let token = TokenText::take(token);
        self.spawn(async move { this.sign_in(&host, &token).await })
    }

    /// Removes the token from the keyring and everything of the account from this computer. The
    /// backend stops working. Before calling this, warn the user if [`LocalBackend::unsent`] is
    /// not zero, because those edits are lost.
    ///
    /// If the token cannot be removed, nothing is, and the account stays as it was. That is also
    /// so if the application ends while the keyring asks for its password. The token itself stays
    /// valid until the user revokes it in Wrike.
    ///
    /// What [`crate::set_aside`] kept stays, see [`Self::kept_aside`].
    pub fn sign_out(&self) -> Later<()> {
        let this = self.clone();
        self.spawn(async move { this.leave().await })
    }

    /// The directories that [`crate::set_aside`] and [`crate::sign_out_and_set_aside`] made. They
    /// contain private data and perhaps edits that Wrike does not have. Nothing here deletes them,
    /// so tell the user about them, at the latest when they sign out.
    pub fn kept_aside(&self) -> Later<Vec<PathBuf>> {
        let data = self.0.settings.data.clone();
        in_thread(move || rescue::kept_aside(&data).map_err(AccountError::from))
    }

    /// Waits until everything the user did is saved, and stops for good. Await it before the
    /// application ends.
    pub fn close(&self) -> Later<()> {
        let this = self.clone();
        self.spawn(async move {
            // Not in turn, because signing in or out may be waiting for the user.
            let lock = this.lock().take();
            this.0.changes.stop();
            this.shut().await?;
            // Another process may start as soon as this has answered.
            drop(lock);
            Ok(())
        })
    }

    fn open(&self) -> MutexGuard<'_, Option<(Account, LocalBackend)>> {
        self.0.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock(&self) -> MutexGuard<'_, Option<Arc<Lock>>> {
        self.0.lock.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Keeps other processes out until the answer is dropped, also if the application is closed
    /// meanwhile.
    fn stay(&self) -> Result<Arc<Lock>, AccountError> {
        self.lock().clone().ok_or_else(about_to_end)
    }

    /// Waits for somebody else, but not longer than the application runs.
    async fn unless_closed<T>(
        &self,
        work: impl Future<Output = Result<T, AccountError>>,
    ) -> Result<T, AccountError> {
        let shift = self.0.changes.begin().ok_or_else(about_to_end)?;
        shift.until_over(work).await.ok_or_else(about_to_end)?
    }

    fn handle(&self) -> Option<&Handle> {
        self.0.runtime.as_ref().map(Runtime::handle)
    }

    fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T, AccountError>> + Send + 'static,
    ) -> Later<T> {
        let (answer, reply) = later();
        if let Some(handle) = self.handle() {
            handle.spawn(async move { answer.give(work.await) });
        }
        reply
    }

    /// Opens the account that was open last time.
    async fn resume(self) -> Result<Start, AccountError> {
        let found = self.find()?;
        let backend = match (found, &self.0.settings.simulator) {
            (Some(account), _) => {
                let dir = self.0.settings.data.join(&account.key);
                // Opening would make a new one. The user would not hear that edits are gone, and
                // SQLite would delete a log that is left and may have some of them.
                if !dir.join(FRESH).exists() && disk::is_without_data(&Store::files(&dir))? {
                    return Err(AccountError::Missing);
                }
                let backend = self.open_backend(&account, true).await?;
                *self.open() = Some((account, backend.clone()));
                backend
            }
            // The simulator tells who its user is.
            (None, Some(simulator)) => {
                let (address, token) = (simulator.address.clone(), simulator.token.clone());
                self.sign_in(&address, &token).await?
            }
            (None, None) => return Ok(Start::SignedOut(self)),
        };
        Ok(Start::Ready(self, backend))
    }

    /// Looks for an account, and finishes signing out where that was interrupted.
    fn find(&self) -> io::Result<Option<Account>> {
        let mut found = None;
        for entry in fs::read_dir(&self.0.settings.data)? {
            let dir = entry?.path();
            if dir.join(LEAVING).exists() {
                let key = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
                self.remove_data(&key)?;
                self.remove_token_later(key);
                continue;
            }
            let about = match fs::read(dir.join(ABOUT)) {
                Ok(about) => about,
                Err(_) if !dir.join(ABOUT).exists() => {
                    // Signing in or out was interrupted at its first or last step. This removes
                    // the directory only if nothing else is in it.
                    disk::remove_file(&dir.join(LEAVING).with_extension("new")).ok();
                    fs::remove_dir(&dir).ok();
                    continue;
                }
                Err(error) => return Err(error),
            };
            found = Some(serde_json::from_slice(&about)?);
        }
        Ok(found)
    }

    /// Removes everything of an account but the marker, so that this starts again if it is
    /// interrupted.
    fn remove_data(&self, key: &str) -> io::Result<()> {
        let dir = self.0.settings.data.join(key);
        disk::remove_dir(&self.0.settings.cache.join(key))?;
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.is_dir() {
                disk::remove_dir(&path)?;
            } else if !path.ends_with(LEAVING) {
                disk::remove_file(&path)?;
            }
        }
        Ok(())
    }

    /// Removes a token that was left behind, and then the marker. The keyring may be locked, which
    /// must not hold up the start. If it fails, the marker makes sure that it is tried again.
    fn remove_token_later(&self, key: String) {
        let dir = self.0.settings.data.join(&key);
        // Not `self`, because waiting for the keyring must not keep the application from ending.
        let (core, secrets) = (Arc::downgrade(&self.0), self.0.secrets.clone());
        let (turn, changes) = (self.0.turn.clone(), self.0.changes.clone());
        let work = async move {
            let _turn = turn.lock().await;
            // Without a marker, somebody signed in to the account again.
            if !dir.join(LEAVING).exists() {
                return Ok(());
            }
            let shift = changes.begin().ok_or_else(about_to_end)?;
            shift.until_over(secrets.delete(&key)).await.ok_or_else(about_to_end)??;
            let _lock = core.upgrade().map(Self).ok_or_else(about_to_end)?.stay()?;
            disk::remove_dir(&dir).map_err(AccountError::from)
        };
        if let Some(handle) = self.handle() {
            handle.spawn(async move {
                if let Err(error) = work.await {
                    tracing::warn!(%error, "a token could not be removed yet");
                }
            });
        }
    }

    async fn sign_in(&self, host: &str, token: &TokenText) -> Result<LocalBackend, AccountError> {
        let _turn = self.0.turn.lock().await;
        let address = host.trim();
        let host: Host = address.parse()?;
        // Anything else that `Host` accepts is on this computer.
        let is_local = !host.name().ends_with("wrike.com");
        if is_local && !self.0.settings.allows_loopback {
            return Err(AccountError::Address);
        }
        let mut account = self.unless_closed(self.check(host, token.token())).await?;
        if is_local {
            // With its port.
            address.clone_into(&mut account.host);
        }
        let open = self.open().clone();
        if let Some((current, _)) = &open
            && current.key != account.key
        {
            return Err(AccountError::OtherAccount {
                current: format!("{} at {}", current.user, current.name),
            });
        }
        let keyring = self.unless_closed(self.0.secrets.unlock()).await?;
        let _lock = self.stay()?;
        let dir = self.0.settings.data.join(&account.key);
        // Until the account is complete, the marker makes sure that its token does not stay behind.
        // It also makes everything next to it go, so it must not come near data.
        let is_new = open.is_none() && (dir.join(LEAVING).exists() || !disk::has_entries(&dir));
        let kept = self.keep(&account, &dir, &keyring, token, is_new).await;
        if let Err(error) = kept {
            if is_new {
                self.remove_token_later(account.key);
            }
            return Err(error);
        }
        let backend = match open {
            Some((_, backend)) => backend,
            None => self.open_backend(&account, false).await?,
        };
        *self.open() = Some((account.clone(), backend.clone()));
        if self.lock().is_none() {
            self.shut().await?;
            return Err(about_to_end());
        }
        backend.command(self.connector(&account, token.token()));
        Ok(backend)
    }

    /// Keeps the account and its token for the next start.
    async fn keep(
        &self,
        account: &Account,
        dir: &Path,
        keyring: &Unlocked,
        token: &TokenText,
        is_new: bool,
    ) -> Result<(), AccountError> {
        let about = serde_json::to_vec_pretty(account).map_err(AccountError::storage)?;
        disk::private_dir(dir)?;
        if is_new {
            disk::replace(&dir.join(LEAVING), b"")?;
            disk::replace(&dir.join(FRESH), b"")?;
        }
        let label = format!("Wrike ({} at {})", account.user, account.name);
        self.unless_closed(keyring.store(&account.key, &label, token)).await?;
        disk::replace(&dir.join(ABOUT), &about)
            .and_then(|()| disk::remove_file(&dir.join(LEAVING)))
            .and_then(|()| disk::sync_dir(Some(dir)))
            .map_err(AccountError::from)
    }

    /// Asks Wrike who this is.
    async fn check(&self, host: Host, token: Token) -> Result<Account, AccountError> {
        let name = host.name().to_owned();
        let client = Client::new(host, &token, self.0.settings.timeouts)?;
        let not_wrike = || AccountError::NotWrike { host: name.clone() };
        let failed = |error| AccountError::from_check(&error, &name);

        let me = Request::ListContacts(ContactQuery { me: true, ..ContactQuery::default() });
        let Reply::Contacts(contacts) = client.send(&me).await.map_err(failed)? else {
            return Err(not_wrike());
        };
        let me = contacts.into_iter().next().ok_or_else(not_wrike)?;
        let company = Request::GetAccount { fields: Vec::new() };
        let Reply::Account(company) = client.send(&company).await.map_err(failed)? else {
            return Err(not_wrike());
        };
        Ok(Account {
            host: name.clone(),
            user: full_name(&me),
            key: safe_key(&[company.id.as_str(), me.id.as_str()]),
            name: company.name.unwrap_or_default(),
        })
    }

    /// With `find_token`, the backend begins to look for its token.
    async fn open_backend(
        &self,
        account: &Account,
        find_token: bool,
    ) -> Result<LocalBackend, AccountError> {
        let Settings { data, cache, allows_loopback, .. } = &self.0.settings;
        let lock = self.stay()?;
        let place = Place {
            data: data.join(&account.key),
            cache: cache.join(&account.key),
            is_local: *allows_loopback,
            lock,
        };
        let fresh = place.data.join(FRESH);
        let backend = LocalBackend::open(place, &self.0.settings, (self.0.maker)()).await?;
        if let Err(error) = disk::remove_file(&fresh) {
            // Only a database that goes missing later would not be noticed.
            tracing::warn!(kind = ?error.kind(), "the mark of a new account could not be removed");
        }
        let (core, account) = (Arc::downgrade(&self.0), account.clone());
        backend.look_for_token(find_token, move |prompt| {
            let (this, account) = (core.upgrade().map(Self), account.clone());
            async move {
                match this {
                    Some(this) => this.find_token(&account, &prompt).await,
                    None => Command::Unconnected(AccountError::TokenMissing),
                }
            }
        });
        Ok(backend)
    }

    /// Gets the token from the keyring, which may ask the user for a password.
    async fn find_token(&self, account: &Account, prompt: &Prompt) -> Command {
        if let Some(simulator) = &self.0.settings.simulator {
            return self.connector(account, simulator.token.token());
        }
        match self.0.secrets.load(&account.key, prompt).await {
            Ok(Some(token)) => self.connector(account, token.token()),
            Ok(None) => Command::Unconnected(AccountError::TokenMissing),
            Err(error) => {
                tracing::warn!(%error, "the keyring did not give the token");
                Command::Unconnected(error)
            }
        }
    }

    fn connector(&self, account: &Account, token: Token) -> Command {
        let timeouts = self.0.settings.timeouts;
        let address = match &self.0.settings.simulator {
            // It may be on another port than last time.
            Some(simulator) => simulator.address.clone(),
            None => account.host.clone(),
        };
        Command::Connect(Connector::new(move || {
            let made = Client::new(address.parse().ok()?, &token, timeouts);
            made.inspect_err(|error| tracing::error!(%error, "no client")).ok()
        }))
    }

    async fn leave(&self) -> Result<(), AccountError> {
        let _turn = self.0.turn.lock().await;
        self.stay()?;
        let Some((account, _)) = self.open().clone() else { return Ok(()) };
        // First, because it may wait for the user, who can also decide to end the application.
        self.unless_closed(self.0.secrets.delete(&account.key)).await?;
        let _lock = self.stay()?;
        let dir = self.0.settings.data.join(&account.key);
        let marker = dir.join(LEAVING);
        disk::replace(&marker, b"")
            // On a full disk there is no room for another file, and leaving is what helps.
            .or_else(|_| fs::rename(dir.join(ABOUT), &marker))?;
        self.shut().await?;
        self.remove_data(&account.key)
            .and_then(|()| disk::remove_dir(&dir))
            .map_err(AccountError::from)
    }

    async fn shut(&self) -> Result<(), AccountError> {
        let open = self.open().take();
        if let Some((_, backend)) = open {
            let closing = tokio::task::spawn_blocking(move || backend.close());
            closing.await.map_err(AccountError::storage)?;
        }
        Ok(())
    }
}

impl Drop for Core {
    /// Dropping the runtime would wait for downloads, perhaps on the main thread.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

pub(crate) fn about_to_end() -> AccountError {
    AccountError::Storage("the application is about to end".to_owned())
}

fn full_name(contact: &wire::Contact) -> String {
    let names = [&contact.first_name, &contact.last_name];
    let names: Vec<_> = names.into_iter().flatten().map(|name| name.trim()).collect();
    names.join(" ").trim().to_owned()
}

/// A name for directories. Ids are letters, digits and `=`, but they come from outside.
fn safe_key(ids: &[&str]) -> String {
    let clean = |id: &&str| -> String { id.chars().filter(char::is_ascii_alphanumeric).collect() };
    ids.iter().map(clean).collect::<Vec<_>>().join("-")
}
