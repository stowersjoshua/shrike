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

    /// Puts `instead` in the place of the current page, because the folder there is gone, and
    /// forgets all others that are gone, so that nobody goes back to one.
    pub fn leave_lost(&mut self, instead: Page, is_there: impl Fn(Page) -> bool) -> Place {
        if let Some(place) = self.places.get_mut(self.at).filter(|place| place.page != instead) {
            *place = instead.into();
        }
        let mut kept: Vec<Place> = Vec::new();
        let mut at = 0;
        for (old, place) in std::mem::take(&mut self.places).into_iter().enumerate() {
            // Of two that are the same now, the first knows how far it was scrolled.
            let is_new = kept.last().is_none_or(|last| last.page != place.page);
            if is_new && is_there(place.page) {
                kept.push(place);
            }
            if old == self.at {
                at = kept.len().saturating_sub(1);
            }
        }
        self.places = kept;
        self.at = at;
        self.places.get(at).copied().unwrap_or(instead.into())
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
    fn a_lost_folder_is_replaced_and_forgotten() {
        let table = |id| Page::Folder(FolderId(id), ViewKind::Table);
        let (parent, lost) = (table(1), table(2));
        let position = Position { x: 0.0, y: 300.0 };
        let mut history = History::default();
        for page in [Page::MyWork, lost, parent] {
            history.visit(page);
        }
        history.leave(position);
        history.visit(lost);
        history.visit(Page::Recent);
        history.back();
        let place = history.leave_lost(parent, |page| page != lost);
        assert_eq!(place, Place { page: parent, position }, "where the parent was left");
        assert_eq!(history.current(), Some(parent));
        assert_eq!(history.forward().map(|place| place.page), Some(Page::Recent));
        history.back();
        assert_eq!(history.back().map(|place| place.page), Some(Page::MyWork));
        assert!(!history.can_go_back());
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
