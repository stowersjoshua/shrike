//! Preferences that views follow. The application loads, saves and edits them.

use std::cell::RefCell;
use std::rc::Rc;

use serde::{Deserialize, Serialize};

use crate::{Signal, Subscription};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub style: Style,
    pub density: Density,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Style {
    #[default]
    System,
    Light,
    Dark,
}

/// Height of list rows. In CSS it is the variable `--row-height`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Density {
    #[default]
    Compact,
    Comfortable,
}

impl Density {
    /// Row height in pixels, for canvases.
    pub fn row_height(self) -> i32 {
        match self {
            Self::Compact => 28,
            Self::Comfortable => 36,
        }
    }

    /// Style class that the window carries.
    pub fn css_class(self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Comfortable => "comfortable",
        }
    }
}

/// Shared, observable [`Preferences`].
#[derive(Clone, Debug, Default)]
pub struct Prefs {
    value: Rc<RefCell<Preferences>>,
    changed: Signal<()>,
}

impl Prefs {
    pub fn new(value: Preferences) -> Self {
        Self { value: Rc::new(RefCell::new(value)), changed: Signal::new() }
    }

    pub fn get(&self) -> Preferences {
        self.value.borrow().clone()
    }

    pub fn update(&self, change: impl FnOnce(&mut Preferences)) {
        let mut value = self.get();
        change(&mut value);
        if *self.value.borrow() != value {
            self.value.replace(value);
            self.changed.emit(&());
        }
    }

    pub fn on_change(&self, f: impl Fn() + 'static) -> Subscription {
        self.changed.connect(move |()| f())
    }
}
