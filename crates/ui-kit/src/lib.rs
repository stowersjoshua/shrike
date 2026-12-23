//! Shared widgets, styles and helpers for all views.
//!
//! **Writing a view?** Start with [`View`] (what to implement) and [`ViewContext`] (what you get).
//! Read tasks from [`LiveData`], change them through [`Edits`], and draw with [`paint`] and
//! [`Palette`], so that the view follows the user's theme and density.
//!
//! | You need | Use |
//! |---|---|
//! | People and status marks | [`Avatars`], [`Swatch`], or [`paint`] on a canvas |
//! | Choose a person, status, folder or date | [`person_picker`], [`status_picker`], [`folder_picker`], [`date_picker`], opened with [`pop_at`] |
//! | Change several people, folders or choices at once | [`Members`], [`Chosen`], [`common`], [`place_picker`] |
//! | The menu on a task, and giving the focus back after it | [`task_menu`], [`focus_after`] |
//! | Complete, delete, move or copy tasks | [`change`], [`copy`] |
//! | A layout for small windows | [`max_width`] and [`max_height`], which keep the focus |
//! | A sideways scroll bar that covers nothing | [`slim_sideways_bar`] and [`SIDEWAYS_BAR`] |
//! | Controls in the filter bar | [`chip_button`], [`chip_menu`], [`chip_toggle`] |
//! | A form in a popover that also fits a narrow window | [`fit_narrow`], [`chip_row`] |
//! | "Moved. Undo" | [`Edits::submit`] shows it; [`Toasts`] for anything else |
//! | Nothing to show, or a lasting state | [`empty_state`], [`nothing_to_show`], [`Notice`] |
//! | Save something the user typed | [`Saving`], so that quitting waits for it |
//! | Check what is written in a field | [`SpellChecker`], with [`LiveData::spelling`] |
//! | Say something to a screen reader | [`announce`], never GTK's own |
//! | Names for screen readers and test scripts | [`describe`] |
//! | How much is open in a folder | [`OpenCounts`] |
//! | Get, open and save a file, and say how far it is | [`download`], [`open_outside`], [`save_copy`] |
//! | A picture from a file | [`read_picture`], away from the main thread |
//! | Show files over the whole window | [`Navigate::show_files`] |
//! | Dates and durations as text | [`format`], and [`read_lag`] for what is typed |
//! | Rules of your own | [`add_style`] |
//!
//! Give widgets that a test clicks a name with `set_widget_name`; scenes find them by it.

mod adapt;
mod announce;
pub mod change;
mod chip;
mod clock;
pub mod color;
mod command;
pub mod copy;
pub mod describe;
mod edits;
mod field_form;
mod files;
mod filter_bar;
mod filter_text;
pub mod format;
mod lag;
mod live;
mod marks;
mod members;
mod open_counts;
pub mod paint;
mod palette;
mod picker;
mod picture;
pub mod places;
mod preedit;
mod prefs;
mod saving;
mod search_list;
mod selection;
mod sideways;
mod signal;
mod spelling;
mod states;
mod task_menu;
mod theme;
mod toast;
mod view;

pub use adapt::{max_height, max_width};
pub use announce::announce;
pub use chip::*;
pub use clock::*;
pub use command::*;
pub use edits::*;
pub use files::*;
pub use filter_bar::*;
pub use filter_text::{describe_condition, property_text};
pub use lag::read_lag;
pub use live::*;
pub use marks::*;
pub use members::*;
pub use open_counts::*;
pub use palette::*;
pub use picker::*;
pub use picture::*;
pub use preedit::*;
pub use prefs::*;
pub use saving::{Saving, all_saved, forget_problems};
pub use search_list::*;
pub use selection::*;
pub use sideways::*;
pub use signal::*;
pub use spelling::{SpellChecker, SpelledView, Spelling};
pub use states::*;
pub use task_menu::*;
pub use theme::{ThemeFile, add_style, theme_path};
pub use toast::*;
pub use view::*;

/// Loads the icons and the stylesheet. Call it once, after `adw::init`.
pub fn init() {
    if let Some(display) = gtk::gdk::Display::default() {
        theme::init(&display);
    }
}
