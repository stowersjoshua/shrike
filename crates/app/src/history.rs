//! Where the user has been.

use model::{FolderId, Scope};
use serde::{Deserialize, Serialize};
use ui_kit::{Position, ViewKind};

/// A page of the application.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Page {
    MyWork,
    Recent,
    Pending,
    Folder(FolderId, ViewKind),
}

impl Page {
    pub fn scope(self) -> Option<Scope> {
        match self {
            Self::MyWork => Some(Scope::MyWork),
            Self::Folder(id, _) => Some(Scope::Folder(id)),
            Self::Recent | Self::Pending => None,
        }
    }

    pub fn view(self) -> Option<ViewKind> {
        match self {
            Self::MyWork => Some(ViewKind::MyWork),
            Self::Folder(_, kind) => Some(kind),
            Self::Recent | Self::Pending => None,
        }
    }
}

/// A page with the scroll position it was left at.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Place {
    pub page: Page,
    pub position: Position,
}

impl From<Page> for Place {
    fn from(page: Page) -> Self {
        Self { page, position: Position::default() }
    }
}

/// Back and forward, like in a web browser.
#[derive(Clone, Debug, Default)]
pub struct History {
    places: Vec<Place>,
    at: usize,
}

const LIMIT: usize = 100;

impl History {
    pub fn current(&self) -> Option<Page> {
        self.places.get(self.at).map(|place| place.page)
    }

    /// Goes to a new page and forgets the ones ahead.
    pub fn visit(&mut self, page: Page) {
        if self.current() == Some(page) {
            return;
        }
        self.places.truncate(self.at + 1);
        self.places.push(page.into());
        if self.places.len() > LIMIT {
            self.places.remove(0);
        }
        self.at = self.places.len() - 1;
    }

    /// Remembers how far the current page is scrolled, before leaving it.
    pub fn leave(&mut self, position: Position) {
        if let Some(place) = self.places.get_mut(self.at) {
            place.position = position;
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.at > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.at + 1 < self.places.len()
    }

    pub fn back(&mut self) -> Option<Place> {
        self.at = self.at.checked_sub(1)?;
        self.places.get(self.at).copied()
    }

    pub fn forward(&mut self) -> Option<Place> {
        let place = self.places.get(self.at + 1).copied()?;
        self.at += 1;
        Some(place)
    }
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use super::*;

    #[test]
    fn cap_navigation__history_returns_with_view_kind_and_position() {
        let mut history = History::default();
        let first = Page::Folder(FolderId(1), ViewKind::Gantt);
        history.visit(first);
        history.leave(Position { x: 40.0, y: 700.0 });
        history.visit(Page::MyWork);
        history.visit(Page::Folder(FolderId(2), ViewKind::Board));
        history.back();
        let place = history.back();
        assert_eq!(place, Some(Place { page: first, position: Position { x: 40.0, y: 700.0 } }));
        assert_eq!(history.back(), None);
        assert_eq!(history.current(), Some(first));
        assert_eq!(history.forward().map(|place| place.page), Some(Page::MyWork));
    }

    #[test]
    fn visiting_forgets_what_was_ahead() {
        let mut history = History::default();
        history.visit(Page::MyWork);
        history.visit(Page::Recent);
        history.back();
        history.visit(Page::Pending);
        assert!(!history.can_go_forward());
        assert!(history.can_go_back());
    }
}
