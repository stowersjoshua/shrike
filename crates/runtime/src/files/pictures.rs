//! Which files the pictures in descriptions are.
//!
//! The rules are in `docs/adr/2026-12-23-pictures-are-files-of-the-task.md`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use api::{Id, NetError, Reply, Request};
use model::{AttachmentId, BackendError, TaskId};
use tokio::sync::OnceCell;
use tokio::time::timeout;

use super::{Downloads, explain, lock};
use crate::writer::Notes;

/// What Wrike said about numbers. That never changes, so it is kept.
const NUMBERS: &str = "runtime/file-numbers";

/// How long pictures that are known wait for the others.
const PATIENCE: Duration = Duration::from_secs(3);

pub(crate) struct Pictures {
    downloads: Arc<Downloads>,
    notes: Notes,
    known: Mutex<Known>,
    is_read: OnceCell<()>,
    /// Held while Wrike is asked, so that nothing is asked twice. What is known needs no wait.
    asking: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct Known {
    ids: BTreeMap<u32, Id>,
    /// Wrike does not know these. They are asked about again after a restart.
    strange: BTreeSet<u32>,
}

impl Known {
    fn missing(&self, wanted: &BTreeSet<u32>) -> Vec<u32> {
        let is_missing = |n: &u32| !self.ids.contains_key(n) && !self.strange.contains(n);
        wanted.iter().copied().filter(is_missing).collect()
    }
}

impl Pictures {
    pub(crate) fn new(downloads: Arc<Downloads>, notes: Notes) -> Self {
        Self {
            downloads,
            notes,
            known: Mutex::default(),
            is_read: OnceCell::new(),
            asking: tokio::sync::Mutex::default(),
        }
    }

    pub(crate) async fn find(
        self: &Arc<Self>,
        task: TaskId,
        addresses: &[String],
    ) -> Result<Vec<Result<AttachmentId, BackendError>>, BackendError> {
        let numbers: Vec<_> = addresses.iter().map(|address| number(address)).collect();
        let wanted: BTreeSet<_> = numbers.iter().flatten().copied().collect();
        if wanted.is_empty() {
            return Ok(vec![Err(BackendError::NotFound); addresses.len()]);
        }
        self.is_read.get_or_try_init(|| self.read()).await?;
        let trouble = self.learn_soon(&wanted).await.err();
        let files = self.downloads.listed(task).await?;
        let known = lock(&self.known);
        let file = |number: Option<u32>| {
            let number = number.ok_or(BackendError::NotFound)?;
            let Some(id) = known.ids.get(&number) else {
                let is_strange = known.strange.contains(&number);
                let trouble = trouble.clone().filter(|_| !is_strange);
                return Err(trouble.unwrap_or(BackendError::NotFound));
            };
            let listed = files.iter().find(|listed| listed.remote == *id);
            listed.map(|listed| listed.file.id).ok_or(BackendError::NotFound)
        };
        Ok(numbers.into_iter().map(file).collect())
    }

    async fn read(&self) -> Result<(), BackendError> {
        let text = self.notes.load(NUMBERS).await?;
        // If it cannot be read, Wrike is asked again.
        let ids = text.and_then(|text| serde_json::from_str(&text).ok());
        lock(&self.known).ids = ids.unwrap_or_default();
        Ok(())
    }

    /// Asks about the numbers that are new. If others are known, their pictures do not wait for long;
    /// the answer is there when somebody asks again.
    async fn learn_soon(self: &Arc<Self>, wanted: &BTreeSet<u32>) -> Result<(), BackendError> {
        let missing = lock(&self.known).missing(wanted);
        if missing.is_empty() || missing.len() == wanted.len() {
            return self.learn(wanted).await;
        }
        let (this, wanted) = (self.clone(), wanted.clone());
        let answer = tokio::spawn(async move { this.learn(&wanted).await });
        match timeout(PATIENCE, answer).await {
            Ok(Ok(learned)) => learned,
            Ok(Err(_)) | Err(_) => Err(BackendError::Offline),
        }
    }

    /// Asks Wrike about the numbers that are new.
    async fn learn(&self, wanted: &BTreeSet<u32>) -> Result<(), BackendError> {
        if lock(&self.known).missing(wanted).is_empty() {
            return Ok(());
        }
        let _turn = self.asking.lock().await;
        // Somebody else may just have asked.
        let missing = lock(&self.known).missing(wanted);
        if missing.is_empty() {
            return Ok(());
        }
        let found = self.ask(&missing).await?;
        let text = {
            let mut known = lock(&self.known);
            known.strange.extend(missing.iter().filter(|number| !found.contains_key(number)));
            known.ids.extend(found);
            serde_json::to_string(&known.ids).map_err(super::storage)?
        };
        self.notes.save(NUMBERS, text).await
    }

    async fn ask(&self, numbers: &[u32]) -> Result<BTreeMap<u32, Id>, BackendError> {
        let client = self.downloads.shared.client().ok_or(BackendError::Offline)?;
        lock(&self.downloads.pace).spend(Instant::now());
        let request = Request::ConvertAttachmentNumbers { numbers: numbers.to_vec() };
        let rows = match client.send(&request).await {
            Ok(Reply::Ids(rows)) => rows,
            Ok(_) => Vec::new(),
            Err(error) => {
                if let NetError::Status { code: 429, retry_after, .. } = &error {
                    lock(&self.downloads.pace).pause(Instant::now(), *retry_after);
                }
                return Err(explain(&error));
            }
        };
        let pair = |row: api::wire::ConvertedId| Some((row.api_v2_id?.parse().ok()?, row.id));
        Ok(rows.into_iter().filter_map(pair).collect())
    }
}

/// The number of the attachment in an address that Wrike writes into descriptions.
fn number(address: &str) -> Option<u32> {
    let path = match address.split_once("//") {
        Some(("" | "https:", rest)) => {
            let (host, path) = rest.split_once('/')?;
            let is_wrike = host == "wrike.com" || host.ends_with(".wrike.com");
            // Neither a login nor a port before the path.
            let is_plain = host.bytes().all(|b| b.is_ascii_alphanumeric() || b"-.".contains(&b));
            (is_wrike && is_plain).then_some(path)?
        }
        Some(_) => return None,
        None => address.strip_prefix('/')?,
    };
    let path = path.split(['?', '#']).next()?;
    let digits = match path.split('/').collect::<Vec<_>>().as_slice() {
        ["filemeta", _, name, ..] => name.strip_prefix('F')?.split_once(".A")?.0,
        ["attachments", number, ..] => number,
        _ => return None,
    };
    let is_number = digits.bytes().all(|byte| byte.is_ascii_digit());
    // Wrike refuses a whole list for one larger number.
    digits.parse().ok().filter(|number| is_number && i32::try_from(*number).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_addresses_of_wrike_have_a_number() {
        for address in [
            "https://storage-eu.www.wrike.com/filemeta/thumb800/F1001.A7",
            "https://storage-eu.www.wrike.com/filemeta/oriented/F1001.A7",
            "//storage.www.wrike.com/filemeta/thumb800/F1001.A7/Tide%20table.png",
            "//storage.www.wrike.com/filemeta/thumb800/F1001.A7?version=2",
            "https://www.wrike.com/attachments/1001/tides.png",
            "/attachments/1001/tides.png",
        ] {
            assert_eq!(number(address), Some(1001), "{address}");
        }
        for address in [
            "",
            "/",
            "tides.png",
            "data:image/png;base64,AAAA",
            "file:///attachments/1001/tides.png",
            "http://www.wrike.com/attachments/1001/tides.png",
            "https://example.com/attachments/1001/tides.png",
            "https://wrike.com.example.com/attachments/1001/tides.png",
            "https://notwrike.com/attachments/1001/tides.png",
            "https://user@www.wrike.com/attachments/1001/tides.png",
            "https://example.com:1@x.wrike.com/attachments/1001/tides.png",
            "https://www.wrike.com/attachments/+1001/tides.png",
            "https://www.wrike.com/attachments/2147483648/tides.png",
            "https://www.wrike.com/attachments/99999999999/tides.png",
            "https://www.wrike.com/filemeta/thumb800/1001.A7",
            "https://www.wrike.com/filemeta/thumb800/F1001",
        ] {
            assert_eq!(number(address), None, "{address}");
        }
    }
}
