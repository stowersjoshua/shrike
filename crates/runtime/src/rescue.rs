//! What to do with data that cannot be opened. It can hold edits that Wrike does not have, so it is
//! moved and never deleted.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use tokio::runtime::Builder;

use crate::account::{ABOUT, Account, LEAVING, in_thread};
use crate::disk::Lock;
use crate::secrets::Secrets;
use crate::{AccountError, Later, Settings, clock, disk};

/// Next to the directories of the accounts, so that signing out does not touch it.
const ASIDE: &str = "set-aside";
/// In there, for what is to take the place of the data.
const NEXT: &str = "next";

/// For data that cannot be opened: moves everything of the account to a directory of its own, and
/// leaves the account signed in, without any data. The answer says where the data is now. Tell the
/// user, because nothing deletes it, not even signing out. Then call [`crate::start`] again, which
/// loads everything from Wrike.
///
/// Offer this when [`crate::start`] gives [`AccountError::Storage`], but let the user try again
/// first: the disk may only be full, and what was not sent yet stays behind in the old data. If
/// the data turns out to be damaged later, await [`crate::Accounts::close`] before this.
///
/// If nobody can tell from the data whose it is, the account is signed out instead.
pub fn set_aside(settings: Settings) -> Later<PathBuf> {
    in_thread(move || {
        let (_lock, dir) = take(&settings)?;
        put_aside(&settings.data, &dir, true).map_err(AccountError::storage)
    })
}

/// For data that cannot be opened: like [`set_aside`], and signs out. The token is removed from the
/// keyring, which may ask the user for its password, and so are downloaded files. If the token
/// cannot be removed, nothing changes.
pub fn sign_out_and_set_aside(settings: Settings) -> Later<PathBuf> {
    in_thread(move || {
        let (_lock, dir) = take(&settings)?;
        let key = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let runtime =
            Builder::new_current_thread().enable_all().build().map_err(AccountError::storage)?;
        runtime.block_on(Secrets::new(&settings).delete(&key))?;
        disk::remove_dir(&settings.cache.join(&key))
            .and_then(|()| put_aside(&settings.data, &dir, false))
            .map_err(AccountError::storage)
    })
}

pub(crate) fn kept_aside(data: &Path) -> io::Result<Vec<PathBuf>> {
    let mut kept = Vec::new();
    match fs::read_dir(data.join(ASIDE)) {
        Ok(entries) => {
            for entry in entries {
                kept.push(entry?.path());
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    kept.retain(|path| !path.ends_with(NEXT));
    kept.sort();
    Ok(kept)
}

/// Keeps other processes out, and finds the directory of the account.
fn take(settings: &Settings) -> Result<(Lock, PathBuf), AccountError> {
    let lock = disk::lock(&settings.data.join("lock")).map_err(AccountError::storage)?;
    let lock = lock.ok_or_else(|| {
        AccountError::Storage("the application is still running; close it first".to_owned())
    })?;
    for entry in fs::read_dir(&settings.data).map_err(AccountError::storage)? {
        let dir = entry.map_err(AccountError::storage)?.path();
        if dir.join(ABOUT).exists() && !dir.join(LEAVING).exists() {
            return Ok((lock, dir));
        }
    }
    Err(AccountError::Storage("there is no account on this computer".to_owned()))
}

/// Moves the directory as a whole, because a database without its side files is damaged for sure.
fn put_aside(data: &Path, dir: &Path, stays: bool) -> io::Result<PathBuf> {
    let aside = data.join(ASIDE);
    let next = aside.join(NEXT);
    disk::private_dir(&aside)?;
    disk::remove_dir(&next)?;
    if stays {
        // First, because it fails if the disk is full, and then nothing has happened yet.
        disk::private_dir(&next)?;
        match fs::read(dir.join(ABOUT)) {
            Ok(about) if serde_json::from_slice::<Account>(&about).is_ok() => {
                disk::write_new(&next.join(ABOUT), &about)?;
            }
            // The next start removes the token.
            _ => disk::write_new(&next.join(LEAVING), b"")?,
        }
    }
    let day = clock::now().strftime("%Y-%m-%d").to_string();
    let mut names = (1..).map(|number| aside.join(format!("{day}-{number}")));
    let place = names.find(|place| !place.exists()).ok_or(io::ErrorKind::StorageFull)?;
    fs::rename(dir, &place)?;
    if stays && let Err(error) = fs::rename(&next, dir) {
        fs::rename(&place, dir)?;
        return Err(error);
    }
    disk::sync_dir(Some(&aside))?;
    disk::sync_dir(Some(data))?;
    Ok(place)
}
