//! Board view: a column per status, or per assignee, importance or dropdown option.
//!
//! | Module | Job |
//! |---|---|
//! | `plan` | Which cards are in which column and lane. No widgets |
//! | `change` | What a drop changes, or why it is not possible. No widgets |
//! | `memory` | Collapsed columns and lanes, kept per folder |
//! | `facts` | What a card shows |
//! | `measure` | Sizes, and how many lines a title needs |
//! | `card` | Draws a card, as a widget and under the pointer |
//! | `cell` | The cards of one column in one lane: a list that has widgets only for what is seen |
//! | `heading` | Titles of columns and lanes |
//! | `holder` | Holds the page, and finishes its layout in one go |
//! | `page` | Puts headings and cells together and scrolls them |
//! | `drag` | A drag with the pointer, from press to drop |
//! | `layer` | The cards under the pointer, and what is said about them |
//! | `moves` | Moving cards, by pointer or keyboard, as edits |
//! | `keys` | Moving the cursor and the cards by keyboard, and the commands |
//! | `actions` | The menu of a card and what it does |
//! | `cursor` | The card the keyboard is on, and the selection |
//! | `idle` | Work that waits until a board is on screen: exact heights |
//! | `chips` | The controls in the filter bar |
//! | `board` | Holds all of it and reacts to changes |
//!
//! The keyboard focus stays on the board itself. Cards come and go while scrolling, so the cursor
//! is a task and not a widget.

mod actions;
mod board;
mod card;
mod cell;
mod change;
mod chips;
mod cursor;
mod drag;
mod facts;
mod heading;
mod holder;
mod idle;
mod keys;
mod layer;
mod measure;
mod memory;
mod moves;
mod page;
mod plan;
mod unanswered;

use std::rc::Rc;

use ui_kit::{View, ViewContext};

/// Builds the view. It shows tasks once [`View::set_scope`] and [`View::set_visible`] were called.
pub fn new(context: ViewContext) -> Rc<dyn View> {
    board::new(context)
}
