//! The token's place: the Secret Service, and nowhere else.

use std::fmt;
use std::time::Duration;

use oo7::Secret;
use oo7::dbus::{Collection, Error, Service, ServiceError};
use rustix::process::{Resource, Rlimit, setrlimit};
use zbus::connection::Builder;

use crate::AccountError;
use crate::settings::{Bus, Settings};

const APPLICATION: &str = "io.github.stowersjoshua.WrikeClient";
/// For answers of the service itself.
const PATIENCE: Duration = Duration::from_secs(20);
/// For the user to type the password of the keyring.
const PROMPT: Duration = Duration::from_secs(180);

/// A token as the user gave it. Nothing prints it.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TokenText(String);

impl TokenText {
    /// Without the spaces and line breaks that copying often adds.
    pub(crate) fn new(text: &str) -> Self {
        Self(text.trim().to_owned())
    }

    pub(crate) fn token(&self) -> api::Token {
        api::Token::new(&self.0)
    }
}

impl fmt::Debug for TokenText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokenText(hidden)")
    }
}

/// Tokens by the key of their account.
#[derive(Clone, Debug)]
pub(crate) enum Secrets {
    Keyring(Bus),
    /// The simulator's token comes from outside with every start.
    Nowhere,
}

impl Secrets {
    pub(crate) fn new(settings: &Settings) -> Self {
        match settings.simulator {
            Some(_) => Self::Nowhere,
            None => Self::Keyring(settings.session_bus.clone()),
        }
    }

    pub(crate) async fn load(&self, account: &str) -> Result<Option<TokenText>, AccountError> {
        self.unlock().await?.load(account).await
    }

    /// It is fine if there is none.
    pub(crate) async fn delete(&self, account: &str) -> Result<(), AccountError> {
        self.unlock().await?.delete(account).await
    }

    /// Opens the keyring, which may ask the user for a password. Nothing is changed by that.
    pub(crate) async fn unlock(&self) -> Result<Unlocked, AccountError> {
        match self {
            Self::Keyring(bus) => open(bus).await.map(|keyring| Unlocked(Some(keyring))),
            Self::Nowhere => Ok(Unlocked(None)),
        }
    }
}

/// A keyring that was open a moment ago, if there is one at all.
pub(crate) struct Unlocked(Option<Collection>);

impl Unlocked {
    async fn load(&self, account: &str) -> Result<Option<TokenText>, AccountError> {
        let Some(collection) = &self.0 else { return Ok(None) };
        let find = async {
            let attributes = attributes(account);
            let items = collection.search_items(&attributes).await?;
            match items.first() {
                Some(item) => item.secret().await.map(Some),
                None => Ok(None),
            }
        };
        let secret = within(PATIENCE, find).await?;
        Ok(secret
            .and_then(|secret| std::str::from_utf8(secret.as_bytes()).ok().map(TokenText::new)))
    }

    /// After an error the token may be there nevertheless.
    pub(crate) async fn store(
        &self,
        account: &str,
        label: &str,
        token: &TokenText,
    ) -> Result<(), AccountError> {
        let Some(collection) = &self.0 else { return Ok(()) };
        let secret = Secret::text(&token.0);
        let attributes = attributes(account);
        let create = collection.create_item(label, &attributes, secret, true, None);
        within(PROMPT, create).await.map(drop)
    }

    async fn delete(&self, account: &str) -> Result<(), AccountError> {
        let Some(collection) = &self.0 else { return Ok(()) };
        within(PROMPT, async {
            for item in collection.search_items(&attributes(account)).await? {
                item.delete(None).await?;
            }
            Ok(())
        })
        .await
    }
}

/// A crash of the process, or of a library in it, would write its memory to the disk, and with it
/// the token and everything on screen. Only the soft limit, so that somebody who looks for a crash
/// can raise it again with `prlimit`.
pub(crate) fn keep_out_of_core_dumps() {
    let limits = rustix::process::getrlimit(Resource::Core);
    if let Err(error) = setrlimit(Resource::Core, Rlimit { current: Some(0), ..limits }) {
        tracing::warn!(%error, "a crash may write the token to the disk");
    }
}

fn attributes(account: &str) -> Vec<(&str, &str)> {
    vec![("application", APPLICATION), ("account", account)]
}

/// The user's default keyring, unlocked. Unlocking may ask the user for a password.
async fn open(bus: &Bus) -> Result<Collection, AccountError> {
    let builder = match bus {
        Bus::Usual => Builder::session(),
        Bus::At(address) => Builder::address(address.as_str()),
        Bus::None => return Err(AccountError::NoKeyring),
    };
    // Without a bus there is no keyring either.
    let connection =
        builder.method_timeout(PATIENCE).build().await.map_err(|_| AccountError::NoKeyring)?;
    let collection = within(PROMPT, async {
        Service::new_with_connection(&connection).await?.default_collection().await
    })
    .await?;
    within(PROMPT, async {
        if collection.is_locked().await? {
            collection.unlock(None).await?;
            // Some services report success although the user closed the prompt.
            if collection.is_locked().await? {
                return Err(Error::Dismissed);
            }
        }
        Ok(())
    })
    .await?;
    Ok(collection)
}

async fn within<T>(
    limit: Duration,
    work: impl Future<Output = Result<T, Error>>,
) -> Result<T, AccountError> {
    match tokio::time::timeout(limit, work).await {
        Ok(result) => result.map_err(|error| explain(&error)),
        // The longest waits are for the user.
        Err(_) if limit == PROMPT => Err(AccountError::KeyringLocked),
        Err(_) => Err(AccountError::Keyring("it does not answer".to_owned())),
    }
}

fn explain(error: &Error) -> AccountError {
    let bus = match error {
        Error::Dismissed | Error::Service(ServiceError::IsLocked(_)) => {
            return AccountError::KeyringLocked;
        }
        Error::ZBus(error) | Error::Service(ServiceError::ZBus(error)) => error,
        other => return AccountError::Keyring(other.to_string()),
    };
    if is_absent(bus) { AccountError::NoKeyring } else { AccountError::Keyring(bus.to_string()) }
}

/// Whether the bus says that nobody offers the service, and that it cannot start one.
fn is_absent(error: &zbus::Error) -> bool {
    use zbus::fdo::Error as Fdo;
    match error {
        zbus::Error::FDO(error) => match &**error {
            Fdo::ServiceUnknown(_) | Fdo::NameHasNoOwner(_) | Fdo::NoServer(_) => true,
            Fdo::ZBus(error) => is_absent(error),
            _ => false,
        },
        zbus::Error::MethodError(name, ..) => {
            let name = name.as_str();
            name == "org.freedesktop.DBus.Error.ServiceUnknown"
                || name == "org.freedesktop.DBus.Error.NameHasNoOwner"
                || name.starts_with("org.freedesktop.DBus.Error.Spawn")
        }
        _ => false,
    }
}
