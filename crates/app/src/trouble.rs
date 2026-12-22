//! What to show when the program cannot start: what happened, and what to do about it.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use runtime::{AccountError, Later};

use crate::sign_out;

/// Less than this is as good as nothing for a database.
const SCARCE: u64 = 4 << 20;

/// Why it does not start, as far as that changes what the user can do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cause {
    NoHome,
    DiskFull,
    NotAllowed,
    /// The database was written by a newer version.
    Newer,
    Damaged,
    /// The account is there, but not its database.
    Missing,
    /// The text of the error says it all.
    Other,
}

impl Cause {
    /// `free` is the space on the disk, because one that is full can fail in many ways.
    fn of(error: &AccountError, free: Option<u64>) -> Self {
        match error {
            AccountError::NoHome => Self::NoHome,
            AccountError::DiskFull(_) => Self::DiskFull,
            AccountError::Storage(_) if free.is_some_and(|free| free < SCARCE) => Self::DiskFull,
            AccountError::NotAllowed(_) => Self::NotAllowed,
            AccountError::Newer(_) => Self::Newer,
            AccountError::Damaged(_) => Self::Damaged,
            AccountError::Missing => Self::Missing,
            _ => Self::Other,
        }
    }

    /// Whether other data would help. The user's edits may be in there, so it is only offered.
    fn can_start_again(self) -> bool {
        matches!(self, Self::Newer | Self::Damaged | Self::Missing)
    }

    fn title(self) -> &'static str {
        match self {
            Self::NoHome => "There is no place for your data",
            Self::DiskFull => "The disk is full",
            Self::NotAllowed => "Your data cannot be opened",
            Self::Newer => "Your data is from a newer version",
            Self::Damaged => "Your data is damaged",
            Self::Missing => "Your data is missing",
            Self::Other => "Wrike Client could not start",
        }
    }

    /// What to do. `folder` is where the data is.
    fn advice(self, folder: &str) -> String {
        match self {
            Self::NoHome => "Your home directory is not known. Set the variable HOME to it, and \
                             start Wrike Client again."
                .to_owned(),
            Self::DiskFull => "Wrike Client needs a little space to save your edits. Delete \
                               something you do not need, and try again. Nothing was lost."
                .to_owned(),
            Self::NotAllowed => format!(
                "This folder must be yours, and you must be allowed to change it:\n{folder}\n\n\
                 Correct that, and try again. Nothing was lost."
            ),
            Self::Newer => "This version of Wrike Client cannot read it. Install the newest \
                            version, and everything is there again.\n\nYou can also keep a copy \
                            of the data and start again with this version."
                .to_owned(),
            Self::Damaged => "Wrike Client cannot read what it saved on this computer. Everything \
                              that is in Wrike can be loaded again.\n\nKeep a copy of the data \
                              and start again. Edits that were not sent yet are only in the copy."
                .to_owned(),
            Self::Missing => format!(
                "The database in this folder is gone or empty:\n{folder}\n\nIf you have a copy of \
                 it, put it back and try again.\n\nYou can also start again without it. \
                 Everything that is in Wrike is loaded again, but edits that were not sent yet \
                 were only in the database."
            ),
            Self::Other => String::new(),
        }
    }
}

/// Where the runtime keeps its data, by the same rules.
pub fn data_folder(is_simulated: bool) -> PathBuf {
    let name = if is_simulated { "wrike-client-sim" } else { "wrike-client" };
    glib::user_data_dir().join(name)
}

/// Bytes that are free where the data is, or would be.
pub async fn free_space(folder: &Path) -> Option<u64> {
    let name = gio::FILE_ATTRIBUTE_FILESYSTEM_FREE;
    for folder in folder.ancestors() {
        let file = gio::File::for_path(folder);
        if let Ok(info) = file.query_filesystem_info_future(name, glib::Priority::DEFAULT).await {
            return info.has_attribute(name).then(|| info.attribute_uint64(name));
        }
    }
    None
}

/// The page, and what its buttons do.
#[derive(Clone)]
pub struct Trouble {
    pub error: AccountError,
    pub folder: PathBuf,
    pub free: Option<u64>,
    pub again: Rc<dyn Fn()>,
    /// Moves the data to another place, which it tells, and leaves the user signed in.
    pub set_aside: Rc<dyn Fn() -> Later<PathBuf>>,
    /// The same, and signs out.
    pub sign_out: Rc<dyn Fn() -> Later<PathBuf>>,
    /// The data was moved to this place, so now it can start.
    pub moved: Rc<dyn Fn(&Path)>,
}

impl std::fmt::Debug for Trouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Trouble").field("error", &self.error).finish_non_exhaustive()
    }
}

/// A window that says why the program did not start.
pub fn window(app: &adw::Application, trouble: Trouble) -> adw::ApplicationWindow {
    let cause = Cause::of(&trouble.error, trouble.free);
    let advice = match cause {
        Cause::Other => trouble.error.to_string(),
        cause => cause.advice(&crate::preferences::short_path(&trouble.folder)),
    };
    let page = ui_kit::empty_state("dialog-error-symbolic", cause.title(), &advice);
    let end = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .halign(gtk::Align::Center)
        .build();
    let again = gtk::Button::builder().label("Try again").css_classes(["pill"]).build();
    again.connect_clicked({
        let again = trouble.again.clone();
        move |_| again()
    });
    end.append(&again);
    if cause.can_start_again() {
        let copy = gtk::Button::builder()
            .label(match cause {
                Cause::Missing => "Start again without it…",
                _ => "Keep a copy and start again…",
            })
            .css_classes(["pill"])
            .build();
        // Installing the newest version is the better way out of the other one.
        if cause == Cause::Damaged {
            copy.add_css_class("suggested-action");
        }
        copy.connect_clicked({
            let trouble = trouble.clone();
            move |button| ask(button.upcast_ref(), trouble.clone(), cause)
        });
        end.append(&copy);
        let leave = gtk::Button::builder().label("Sign out…").css_classes(["pill", "flat"]).build();
        leave.connect_clicked({
            let trouble = trouble.clone();
            move |button| ask_to_sign_out(button.upcast_ref(), trouble.clone())
        });
        end.append(&leave);
    }
    if cause != Cause::Other
        && let Some(text) = trouble.error.cause()
    {
        let details = gtk::Label::builder()
            .label(text)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .selectable(true)
            .max_width_chars(44)
            .xalign(0.0)
            .css_classes(["dimmed", "caption"])
            .build();
        // The buttons above are as wide as this.
        let details = adw::Clamp::builder().child(&details).maximum_size(340).build();
        let more = gtk::Expander::builder().label("Details").child(&details).build();
        end.append(&more);
    }
    page.set_child(Some(&end));
    let content = adw::ToolbarView::builder().content(&page).build();
    content.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    let window = crate::small_window(app, &content);
    window.set_widget_name("trouble");
    gtk::prelude::GtkWindowExt::set_focus(&window, Some(&again));
    window
}

/// Asks before the data is moved, and says where it goes.
fn ask(at: &gtk::Widget, trouble: Trouble, cause: Cause) {
    let (heading, what, yes) = match cause {
        Cause::Missing => (
            "Start again without the database?",
            "What is left in the folder is moved to a folder of its own, in case it is of use.",
            "Start again",
        ),
        _ => (
            "Keep a copy and start again?",
            "Your data is moved to a folder of its own. Nothing in it is deleted, and it has the \
             edits that Wrike does not have yet.",
            "Keep a copy and start again",
        ),
    };
    let dialog = adw::AlertDialog::builder()
        .heading(heading)
        .body(format!(
            "{what}\n\nYou stay signed in if your account can still be read, and everything else \
             is loaded from Wrike."
        ))
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("copy", yes);
    dialog.set_response_appearance("copy", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("copy"));
    dialog.set_close_response("cancel");
    let place = at.clone();
    dialog.connect_response(Some("copy"), move |_, _| {
        let (trouble, place) = (trouble.clone(), place.clone());
        glib::spawn_future_local(async move {
            match (trouble.set_aside)().await {
                Ok(copy) => (trouble.moved)(&copy),
                Err(error) => fail(&place, "The data could not be moved", &error),
            }
        });
    });
    dialog.present(Some(at));
}

/// For somebody who does not want to go on. Without a window there is no other way.
fn ask_to_sign_out(at: &gtk::Widget, trouble: Trouble) {
    let dialog = adw::AlertDialog::builder()
        .heading("Sign out?")
        .body(
            "The token is removed from the keyring. The data is moved to a folder of its own and \
             not deleted, because it can have edits that Wrike does not have.",
        )
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("sign-out", "Sign out");
    dialog.set_response_appearance("sign-out", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    let place = at.clone();
    dialog.connect_response(Some("sign-out"), move |_, _| {
        let (trouble, place) = (trouble.clone(), place.clone());
        let waiting = sign_out::show_that_it_goes_on(&place);
        glib::spawn_future_local(async move {
            let result = (trouble.sign_out)().await;
            waiting.force_close();
            match result {
                Ok(copy) => (trouble.moved)(&copy),
                Err(error) => fail(&place, "Not signed out", &error),
            }
        });
    });
    dialog.present(Some(at));
}

fn fail(at: &gtk::Widget, heading: &str, error: &AccountError) {
    let problem = adw::AlertDialog::builder().heading(heading).body(error.to_string()).build();
    problem.add_response("close", "Close");
    problem.present(Some(at));
}

/// Another process has the data, and its window could not be raised from here.
pub fn already_running(
    app: &adw::Application,
    again: impl Fn() + 'static,
) -> adw::ApplicationWindow {
    let page = ui_kit::empty_state(
        "dialog-information-symbolic",
        "Wrike Client is already open",
        "Another window uses the data on this computer, perhaps in another session. Go on there, \
         or close it and try again here.",
    );
    ui_kit::add_way_out(&page, "Try again", again);
    let content = adw::ToolbarView::builder().content(&page).build();
    content.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    crate::small_window(app, &content)
}

/// Opening the data takes longer than usual, perhaps because the disk is slow.
pub fn patience(app: &adw::Application) -> adw::ApplicationWindow {
    let page = adw::StatusPage::builder()
        .title("Opening your data")
        .description("This takes longer than usual.")
        .css_classes(["compact"])
        .build();
    let spinner = adw::Spinner::builder().width_request(32).height_request(32).build();
    page.set_child(Some(&spinner));
    let content = adw::ToolbarView::builder().content(&page).build();
    content.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    crate::small_window(app, &content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_advice_fits_the_cause() {
        let text = || "the words do not matter: disk is full, newer version".to_owned();
        let plenty = Some(1 << 40);
        for (error, expected) in [
            (AccountError::NoHome, Cause::NoHome),
            (AccountError::DiskFull(text()), Cause::DiskFull),
            (AccountError::NotAllowed(text()), Cause::NotAllowed),
            (AccountError::Newer(text()), Cause::Newer),
            (AccountError::Damaged(text()), Cause::Damaged),
            (AccountError::Missing, Cause::Missing),
            (AccountError::Storage(text()), Cause::Other),
            (AccountError::Unavailable, Cause::Other),
        ] {
            assert_eq!(Cause::of(&error, plenty), expected, "{error:?}");
        }
        let vague = AccountError::Storage("the database failed: disk I/O error".to_owned());
        assert_eq!(Cause::of(&vague, Some(0)), Cause::DiskFull);
        assert_eq!(Cause::of(&AccountError::Unavailable, Some(0)), Cause::Other);
    }
}
