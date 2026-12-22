//! What to show when the program cannot start: what happened, and what to do about it.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use jiff::civil::Date;
use runtime::AccountError;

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
    /// The text of the error says it all.
    Other,
}

impl Cause {
    /// The runtime has one error for everything about the data on this computer, so this reads its
    /// text. `os error` numbers are the same in every language. If nothing fits, the page shows
    /// the text itself, which is never wrong.
    fn of(error: &AccountError, free: Option<u64>) -> Self {
        let AccountError::Storage(text) = error else { return Self::Other };
        let has = |parts: &[&str]| parts.iter().any(|part| text.contains(part));
        if has(&["no home directory"]) {
            Self::NoHome
        } else if has(&["(os error 28)", "disk is full"]) || free.is_some_and(|free| free < SCARCE)
        {
            Self::DiskFull
        } else if has(&["newer version"]) {
            Self::Newer
        } else if has(&[
            "(os error 13)",
            "(os error 1)",
            "(os error 30)",
            "unable to open",
            "readonly",
        ]) {
            Self::NotAllowed
        } else if has(&["is locked"]) {
            Self::Other
        } else if has(&["database", "stored data", "line 1 column", "expected value"]) {
            Self::Damaged
        } else {
            Self::Other
        }
    }

    /// Whether other data would help. The user's edits may be in there, so it is only offered.
    fn can_start_again(self) -> bool {
        matches!(self, Self::Newer | Self::Damaged)
    }

    fn title(self) -> &'static str {
        match self {
            Self::NoHome => "There is no place for your data",
            Self::DiskFull => "The disk is full",
            Self::NotAllowed => "Your data cannot be opened",
            Self::Newer => "Your data is from a newer version",
            Self::Damaged => "Your data is damaged",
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

/// Moves the data out of the way under a name with the date, and says where it is now.
async fn set_aside(folder: &Path, today: Date) -> Result<PathBuf, String> {
    let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let file = gio::File::for_path(folder);
    for count in 1..100 {
        let more = if count == 1 { String::new() } else { format!("-{count}") };
        let name = format!("{name}-copy-{today}{more}");
        // This never replaces anything, and it is one step: the data is always complete somewhere.
        match file.set_display_name_future(&name, glib::Priority::DEFAULT).await {
            Ok(copy) => return copy.path().ok_or_else(|| "it has no path".to_owned()),
            Err(error) if error.matches(gio::IOErrorEnum::Exists) => {}
            Err(error) => return Err(error.message().to_owned()),
        }
    }
    Err("there are too many copies already".to_owned())
}

/// The page, and what its buttons do.
#[derive(Clone)]
pub struct Trouble {
    pub error: AccountError,
    pub folder: PathBuf,
    pub free: Option<u64>,
    pub today: Date,
    pub again: Rc<dyn Fn()>,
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
            .label("Keep a copy and start again…")
            .css_classes(["pill"])
            .build();
        // Installing the newest version is the better way out of the other one.
        if cause == Cause::Damaged {
            copy.add_css_class("suggested-action");
        }
        let trouble = trouble.clone();
        copy.connect_clicked(move |button| ask(button.upcast_ref(), trouble.clone()));
        end.append(&copy);
    }
    if cause != Cause::Other {
        let details = gtk::Label::builder()
            .label(trouble.error.to_string())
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

fn ask(at: &gtk::Widget, trouble: Trouble) {
    let folder = crate::preferences::short_path(&trouble.folder);
    let dialog = adw::AlertDialog::builder()
        .heading("Keep a copy and start again?")
        .body(format!(
            "{folder} gets another name. Nothing in it is deleted, and it has the edits that Wrike \
             does not have yet.\n\nThen you sign in again, and everything else is loaded from Wrike."
        ))
        .build();
    dialog.add_response("cancel", "Cancel");
    dialog.add_response("copy", "Keep a copy and start again");
    dialog.set_response_appearance("copy", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("copy"));
    dialog.set_close_response("cancel");
    let place = at.clone();
    dialog.connect_response(Some("copy"), move |_, _| {
        let (trouble, place) = (trouble.clone(), place.clone());
        glib::spawn_future_local(async move {
            match set_aside(&trouble.folder, trouble.today).await {
                Ok(copy) => (trouble.moved)(&copy),
                Err(error) => {
                    let problem = adw::AlertDialog::builder()
                        .heading("The copy could not be made")
                        .body(format!("{error}. Nothing was changed."))
                        .build();
                    problem.add_response("close", "Close");
                    problem.present(Some(&place));
                }
            }
        });
    });
    dialog.present(Some(at));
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
        let cause = |text: &str| Cause::of(&AccountError::Storage(text.to_owned()), Some(1 << 40));
        let newer =
            "the local data was written by a newer version (format 9, this version knows 4)";
        for (text, expected) in [
            ("there is no home directory; set HOME", Cause::NoHome),
            ("No space left on device (os error 28)", Cause::DiskFull),
            ("Kein Speicherplatz (os error 28)", Cause::DiskFull),
            ("the database failed: database or disk is full", Cause::DiskFull),
            ("Permission denied (os error 13)", Cause::NotAllowed),
            ("the database failed: unable to open database file", Cause::NotAllowed),
            ("the database failed: file is not a database", Cause::Damaged),
            ("the database failed: database disk image is malformed", Cause::Damaged),
            ("the database failed: database is locked", Cause::Other),
            (newer, Cause::Newer),
        ] {
            assert_eq!(cause(text), expected, "{text}");
        }
        let vague = AccountError::Storage("the database failed: disk I/O error".to_owned());
        assert_eq!(Cause::of(&vague, Some(0)), Cause::DiskFull);
        assert_eq!(Cause::of(&AccountError::Unavailable, Some(0)), Cause::Other);
    }
}
