//! What the board remembers per folder on this computer, also as part of a saved view.

use std::collections::BTreeSet;
use std::sync::Arc;

use gtk::glib;
use model::query::Key;
use model::{Backend, Property, Scope};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    /// Collapsed columns and lanes, by [`name`].
    pub collapsed: BTreeSet<String>,
    pub lanes: Option<Property>,
}

impl Memory {
    /// Reads what was saved. Nothing, or something unreadable, is the default.
    pub async fn load(backend: &Arc<dyn Backend>, scope: Scope) -> Self {
        match backend.load_local(place(scope)).await {
            Ok(Some(text)) => serde_json::from_str(&text).unwrap_or_else(|error| {
                tracing::warn!(%error, "saved board state is not readable, using defaults");
                Self::default()
            }),
            Ok(None) => Self::default(),
            Err(error) => {
                tracing::warn!(%error, "could not load the board state");
                Self::default()
            }
        }
    }

    pub fn save(&self, backend: &Arc<dyn Backend>, scope: Scope) {
        let Ok(text) = serde_json::to_string(self) else { return };
        let reply = backend.save_local(place(scope), text);
        glib::spawn_future_local(async move {
            if let Err(error) = reply.await {
                tracing::warn!(%error, "could not save the board state");
            }
        });
    }

    pub fn is_collapsed(&self, part: Part, by: Property, key: &Key) -> bool {
        self.collapsed.contains(&name(part, by, key))
    }

    /// Returns whether it is collapsed now.
    pub fn toggle(&mut self, part: Part, by: Property, key: &Key) -> bool {
        let name = name(part, by, key);
        let collapsed = !self.collapsed.remove(&name);
        if collapsed {
            self.collapsed.insert(name);
        }
        collapsed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Column,
    Lane,
}

fn place(scope: Scope) -> String {
    match scope {
        Scope::MyWork => "board/my-work".into(),
        Scope::Folder(id) => format!("board/{}", id.0),
    }
}

/// Stays the same between versions: it is stored.
fn name(part: Part, by: Property, key: &Key) -> String {
    let part = match part {
        Part::Column => "column",
        Part::Lane => "lane",
    };
    let by = match by {
        Property::Field(id) => format!("field-{}", id.0),
        other => format!("{other:?}").to_lowercase(),
    };
    let key = match key {
        Key::Status(id) => id.0.to_string(),
        Key::Person(id) => id.0.to_string(),
        Key::Folder(id) => id.0.to_string(),
        Key::Importance(level) => format!("{level:?}").to_lowercase(),
        Key::When(when) => format!("{when:?}").to_lowercase(),
        Key::Month(first) => first.to_string(),
        Key::Minutes(minutes) => minutes.to_string(),
        Key::Checkbox(on) => on.to_string(),
        Key::Text(text) => format!("={text}"),
        Key::Empty => "none".into(),
    };
    format!("{part}/{by}/{key}")
}

#[cfg(test)]
mod tests {
    use demo::DemoBackend;
    use demo::known::{folders, statuses};
    use model::FieldId;

    use super::*;

    #[test]
    #[expect(clippy::disallowed_methods, reason = "a test has no window that could freeze")]
    fn collapsed_columns_survive_a_restart() {
        let backend: Arc<dyn Backend> = Arc::new(DemoBackend::new());
        let scope = Scope::Folder(folders::HARBOR_DRONE);
        let context = glib::MainContext::new();
        let loaded = context.with_thread_default(|| {
            let mut memory = Memory::default();
            let blocked = Key::Status(statuses::BLOCKED);
            assert!(memory.toggle(Part::Column, Property::Status, &blocked));
            memory.lanes = Some(Property::Field(FieldId(1)));
            memory.save(&backend, scope);
            while context.iteration(false) {}
            let loaded = context.block_on(Memory::load(&backend, scope));
            assert_eq!(loaded, memory);
            assert!(loaded.is_collapsed(Part::Column, Property::Status, &blocked));
            assert!(!loaded.is_collapsed(Part::Lane, Property::Status, &blocked));
            context.block_on(Memory::load(&backend, Scope::Folder(folders::EMPTY)))
        });
        assert_eq!(loaded.ok(), Some(Memory::default()));
    }
}
