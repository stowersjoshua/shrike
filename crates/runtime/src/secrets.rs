//! The token's place: the Secret Service, and nowhere else.

use std::fmt;
use std::io::ErrorKind;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use oo7::Secret;
use oo7::dbus::{Collection, Error, Service, ServiceError};
use rustix::process::{Resource, Rlimit, setrlimit};
use zbus::connection::Builder;
use zeroize::Zeroizing;

use crate::AccountError;
use crate::settings::{Bus, Settings};

const APPLICATION: &str = "io.github.stowersjoshua.WrikeClient";
/// For the user to type the password of the keyring.
const PROMPT: Duration = Duration::from_secs(180);

/// A token as the user gave it. Nothing prints it, and its memory is cleared when it is dropped.
///
/// That is all that can be done here at a small price. What `api` makes of it is not cleared:
/// [`api::Token`], and the header that the HTTP client sends with every request, of which the
/// libraries below make copies of their own. While the account is open, the token is in memory in
/// any case, and [`keep_out_of_core_dumps`] is what keeps it from the disk.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TokenText(Zeroizing<String>);

impl TokenText {
    /// Without the spaces and line breaks that copying often adds.
    pub(crate) fn new(text: &str) -> Self {
        Self(Zeroizing::new(text.trim().to_owned()))
    }

    /// The same, and clears what it was made from.
    pub(crate) fn take(text: String) -> Self {
        Self::new(&Zeroizing::new(text))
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

/// Whether the keyring may ask the user for its password. It does so once at most.
#[derive(Debug)]
pub(crate) struct Prompt(AtomicBool);

impl Prompt {
    pub(crate) fn once() -> Self {
        Self(AtomicBool::new(true))
    }

    /// Whether it still may, which it may not again.
    fn take(&self) -> bool {
        self.0.swap(false, Ordering::Relaxed)
    }
}

/// Tokens by the key of their account.
#[derive(Clone, Debug)]
pub(crate) enum Secrets {
    /// Where it is, and how long it may take for an answer that needs no user.
    Keyring(Bus, Duration),
    /// The simulator's token comes from outside with every start.
    Nowhere,
}

impl Secrets {
    pub(crate) fn new(settings: &Settings) -> Self {
        match settings.simulator {
            Some(_) => Self::Nowhere,
            None => Self::Keyring(settings.session_bus.clone(), settings.keyring.answer),
        }
    }

    /// If the keyring is locked and may not ask, this is [`AccountError::KeyringLocked`].
    pub(crate) async fn load(
        &self,
        account: &str,
        prompt: &Prompt,
    ) -> Result<Option<TokenText>, AccountError> {
        self.open(prompt).await?.load(account).await
    }

    /// It is fine if there is none.
    pub(crate) async fn delete(&self, account: &str) -> Result<(), AccountError> {
        self.unlock().await?.delete(account).await
    }

    /// Opens the keyring, which may ask the user for a password. Nothing is changed by that.
    pub(crate) async fn unlock(&self) -> Result<Unlocked, AccountError> {
        self.open(&Prompt::once()).await
    }

    async fn open(&self, prompt: &Prompt) -> Result<Unlocked, AccountError> {
        match self {
            Self::Keyring(bus, patience) => {
                let collection = open(bus, *patience, prompt).await?;
                Ok(Unlocked(Some((collection, *patience))))
            }
            Self::Nowhere => Ok(Unlocked(None)),
        }
    }
}

/// A keyring that was open a moment ago, if there is one at all.
pub(crate) struct Unlocked(Option<(Collection, Duration)>);

impl Unlocked {
    async fn load(&self, account: &str) -> Result<Option<TokenText>, AccountError> {
        let Some((collection, patience)) = &self.0 else { return Ok(None) };
        let find = async {
            let attributes = attributes(account);
            let items = collection.search_items(&attributes).await?;
            match items.first() {
                Some(item) => item.secret().await.map(Some),
                None => Ok(None),
            }
        };
        let secret = within(*patience, find).await?;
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
        let Some((collection, _)) = &self.0 else { return Ok(()) };
        let secret = Secret::text(token.0.as_str());
        let attributes = attributes(account);
        let create = collection.create_item(label, &attributes, secret, true, None);
        within(PROMPT, create).await.map(drop)
    }

    async fn delete(&self, account: &str) -> Result<(), AccountError> {
        let Some((collection, _)) = &self.0 else { return Ok(()) };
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
async fn open(bus: &Bus, patience: Duration, prompt: &Prompt) -> Result<Collection, AccountError> {
    let builder = match bus {
        Bus::Usual => Builder::session(),
        Bus::At(address) => Builder::address(address.as_str()),
        Bus::None => return Err(AccountError::NoKeyring),
    };
    // Without a bus there is no keyring either.
    let connection =
        builder.method_timeout(patience).build().await.map_err(|_| AccountError::NoKeyring)?;
    let collection = within(PROMPT, async {
        let service = Service::new_with_connection(&connection).await?;
        match service.with_alias(Service::DEFAULT_COLLECTION).await? {
            Some(collection) => Ok(collection),
            // Making one asks the user for a new password.
            None if prompt.take() => service.default_collection().await,
            None => Err(Error::Dismissed),
        }
    })
    .await?;
    within(PROMPT, async {
        if collection.is_locked().await? {
            if !prompt.take() {
                return Err(Error::Dismissed);
            }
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
        Err(_) => Err(AccountError::KeyringSilent),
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
    if is_absent(bus) {
        AccountError::NoKeyring
    } else if is_silent(bus) {
        AccountError::KeyringSilent
    } else {
        AccountError::Keyring(bus.to_string())
    }
}

/// Whether the service is there, but there was no answer in time or it ended before.
fn is_silent(error: &zbus::Error) -> bool {
    use zbus::fdo::Error as Fdo;
    match error {
        zbus::Error::InputOutput(error) => error.kind() == ErrorKind::TimedOut,
        zbus::Error::FDO(error) => match &**error {
            Fdo::NoReply(_) | Fdo::Timeout(_) | Fdo::TimedOut(_) => true,
            Fdo::ZBus(error) => is_silent(error),
            _ => false,
        },
        zbus::Error::MethodError(name, ..) => matches!(
            name.as_str(),
            "org.freedesktop.DBus.Error.NoReply"
                | "org.freedesktop.DBus.Error.Timeout"
                | "org.freedesktop.DBus.Error.TimedOut"
        ),
        _ => false,
    }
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

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::os::unix::fs::FileExt;

    use super::*;

    /// What is in this process's memory now, whoever it belongs to.
    fn memory(at: usize, length: usize) -> Vec<u8> {
        let mut bytes = vec![0; length];
        File::open("/proc/self/mem").unwrap().read_exact_at(&mut bytes, at as u64).unwrap();
        bytes
    }

    #[test]
    fn a_token_does_not_stay_in_memory_after_it_was_dropped() {
        // Longer than what the allocator writes into memory that it gets back.
        let text = "an-invented-token-".repeat(12);
        let end = &text.as_bytes()[64..];
        let is_there = |at: usize| memory(at + 64, end.len()) == end;

        let token = TokenText::new(&text);
        let place = token.0.as_ptr() as usize;
        assert!(is_there(place), "this looks at the right place");
        drop(token);
        assert!(!is_there(place));

        let given = text.clone();
        let place = given.as_ptr() as usize;
        drop(TokenText::take(given));
        assert!(!is_there(place), "what the user interface gave is cleared as well");
    }
}
