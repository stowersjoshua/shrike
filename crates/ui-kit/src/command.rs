//! Commands: one entry each feeds the palette, the shortcuts window, the menus and the keys.

use std::fmt;
use std::rc::Rc;

/// Something the user can do, by key, menu or palette.
#[derive(Clone)]
pub struct Command {
    /// Action name without a group, such as `toggle-critical-path`. Unique in its view.
    pub id: &'static str,
    /// Imperative, as in a menu: "Show the critical path".
    pub title: String,
    pub group: CommandGroup,
    /// GTK accelerators such as `<Control>k`; the first one is shown.
    ///
    /// Keys of a view work only while the view has the focus, so single letters are fine there.
    pub keys: Vec<&'static str>,
    /// Extra words the palette finds it by.
    pub also: &'static str,
    run: Rc<dyn Fn()>,
    enabled: Rc<dyn Fn() -> bool>,
}

/// Sections of the shortcuts window, in this order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum CommandGroup {
    General,
    Navigation,
    Tasks,
    Folders,
    View,
    Timeline,
    Files,
}

impl CommandGroup {
    pub const ALL: [Self; 7] = [
        Self::General,
        Self::Navigation,
        Self::Tasks,
        Self::Folders,
        Self::View,
        Self::Timeline,
        Self::Files,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Navigation => "Navigation",
            Self::Tasks => "Tasks",
            Self::Folders => "Folders",
            Self::View => "View",
            Self::Timeline => "Timeline",
            Self::Files => "Files",
        }
    }
}

impl Command {
    pub fn new(
        id: &'static str,
        title: impl Into<String>,
        group: CommandGroup,
        run: impl Fn() + 'static,
    ) -> Self {
        Self {
            id,
            title: title.into(),
            group,
            keys: Vec::new(),
            also: "",
            run: Rc::new(run),
            enabled: Rc::new(|| true),
        }
    }

    #[must_use]
    pub fn keys(mut self, keys: &[&'static str]) -> Self {
        self.keys = keys.to_vec();
        self
    }

    /// Extra search words: "baseline" for a command titled "Compare dates".
    #[must_use]
    pub fn also(mut self, words: &'static str) -> Self {
        self.also = words;
        self
    }

    /// Offered only while `enabled` returns true, for example when a task is selected.
    #[must_use]
    pub fn when(mut self, enabled: impl Fn() -> bool + 'static) -> Self {
        self.enabled = Rc::new(enabled);
        self
    }

    pub fn is_enabled(&self) -> bool {
        (self.enabled)()
    }

    /// Does it, unless it is not possible right now.
    pub fn run(&self) {
        if self.is_enabled() {
            (self.run)();
        }
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Command")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}
