//! Signing out: asks first, and says what would be lost.

use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use ui_kit::format;

use crate::account::Account;
use crate::preferences::short_path;

/// Old data that could not be opened. It is private, can have edits that Wrike does not have, and
/// stays until the user deletes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kept {
    /// Has all of it.
    folder: PathBuf,
    count: usize,
}

impl Kept {
    /// Looks for it. `None` if there is none.
    pub fn of(account: &Rc<dyn Account>) -> impl Future<Output = Option<Self>> + use<> {
        let places = account.kept_aside();
        async move {
            match places.await {
                Ok(places) => Self::new(&places),
                Err(error) => {
                    tracing::warn!(%error, "nobody knows whether there is old data");
                    None
                }
            }
        }
    }

    fn new(places: &[PathBuf]) -> Option<Self> {
        let folder = places.first()?.parent()?.to_owned();
        Some(Self { folder, count: places.len() })
    }

    /// How much there is, such as "1 copy".
    pub fn amount(&self) -> String {
        match self.count {
            1 => "1 copy".to_owned(),
            n => format!("{n} copies"),
        }
    }

    pub fn path(&self) -> String {
        short_path(&self.folder)
    }

    /// For a page of somebody who is not signed in.
    pub fn banner(self) -> adw::Banner {
        let title = format!("Old data that could not be opened is still in {}", self.path());
        let banner = adw::Banner::builder()
            .title(glib::markup_escape_text(&title))
            .button_label("Open the folder")
            .revealed(true)
            .build();
        banner.connect_button_clicked(move |banner| self.open_folder(banner.upcast_ref()));
        banner
    }

    /// What signing out leaves behind.
    fn stays(&self) -> String {
        format!(
            "{} of old data that could not be opened {} in {}. This can have private text, and \
             edits that Wrike does not have. If you do not need it, delete it yourself.",
            self.amount(),
            if self.count == 1 { "stays" } else { "stay" },
            self.path()
        )
    }

    /// Shows it in the file manager.
    pub fn open_folder(&self, at: &gtk::Widget) {
        let launcher = gtk::FileLauncher::new(Some(&gio::File::for_path(&self.folder)));
        let window = at.root().and_downcast::<gtk::Window>();
        let (at, path) = (at.clone(), self.path());
        glib::spawn_future_local(async move {
            let Err(error) = launcher.launch_future(window.as_ref()).await else { return };
            // Closing the question which application to use is fine.
            if error.matches(gtk::DialogError::Dismissed) {
                return;
            }
            let problem = adw::AlertDialog::builder()
                .heading("The folder could not be opened")
                .body(format!("Open it yourself with a file manager:\n{path}"))
                .build();
            problem.add_response("close", "Close");
            problem.present(Some(&at));
        });
    }
}

/// Asks whether to sign out. `review` shows the edits that would be lost. `done` is called when
/// everything of the account is gone.
pub fn ask(
    parent: &gtk::Widget,
    account: &Rc<dyn Account>,
    agents: &mcp::Host,
    review: Rc<dyn Fn()>,
    done: Rc<dyn Fn()>,
) {
    let (parent, account, kept) = (parent.clone(), account.clone(), Kept::of(account));
    let agents = agents.clone();
    glib::spawn_future_local(async move {
        let kept = kept.await;
        question(&parent, &account, &agents, kept.as_ref(), review, done);
    });
}

fn question(
    parent: &gtk::Widget,
    account: &Rc<dyn Account>,
    agents: &mcp::Host,
    kept: Option<&Kept>,
    review: Rc<dyn Fn()>,
    done: Rc<dyn Fn()>,
) {
    let unsent = account.unsent();
    let (heading, body) = words(unsent);
    let dialog = adw::AlertDialog::builder().heading(heading).body(body).build();
    if let Some(kept) = kept {
        dialog.set_extra_child(Some(&what_stays(kept)));
    }
    dialog.set_widget_name("sign-out");
    dialog.add_response("cancel", "Cancel");
    if unsent > 0 {
        dialog.add_response("review", "Review them");
        dialog.set_response_appearance("review", adw::ResponseAppearance::Suggested);
        dialog.add_response("sign-out", "Sign out and lose them");
        dialog.set_default_response(Some("review"));
    } else {
        dialog.add_response("sign-out", "Sign out");
        dialog.set_default_response(Some("cancel"));
    }
    dialog.set_response_appearance("sign-out", adw::ResponseAppearance::Destructive);
    dialog.set_close_response("cancel");
    let (place, account, agents) = (parent.clone(), account.clone(), agents.clone());
    dialog.connect_response(None, move |_, response| match response {
        "review" => review(),
        // More may have failed while the question was open.
        "sign-out" if account.unsent() > unsent => {
            ask(&place, &account, &agents, review.clone(), done.clone());
        }
        "sign-out" => leave(&place, &account, &agents, done.clone()),
        _ => {}
    });
    dialog.present(Some(parent));
}

fn what_stays(kept: &Kept) -> gtk::Widget {
    let content = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
    let text = gtk::Label::builder()
        .label(kept.stays())
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .justify(gtk::Justification::Center)
        .css_classes(["body"])
        .build();
    let open = gtk::Button::builder().label("Open the folder").halign(gtk::Align::Center).build();
    open.connect_clicked({
        let kept = kept.clone();
        move |button| kept.open_folder(button.upcast_ref())
    });
    content.append(&text);
    content.append(&open);
    content.upcast()
}

fn words(unsent: usize) -> (String, String) {
    let all = "All data of this account is removed from this computer, with comments and \
               descriptions that you have not finished. The token is removed from the keyring. \
               Nothing changes in Wrike.";
    if unsent == 0 {
        return ("Sign out?".to_owned(), all.to_owned());
    }
    let edits = format::count(unsent, "edit");
    let (are, them) = if unsent == 1 { ("is", "It") } else { ("are", "They") };
    (
        format!("Sign out and lose {edits}?"),
        format!("{edits} {are} not in Wrike yet. {them} would be lost.\n\n{all}"),
    )
}

/// Stays in front until it is closed, because whatever is edited while signing out would be lost.
pub fn show_that_it_goes_on(parent: &gtk::Widget) -> adw::Dialog {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .css_classes(["signing-out"])
        .build();
    content.append(&adw::Spinner::builder().width_request(32).height_request(32).build());
    content.append(&gtk::Label::builder().label("Signing out…").css_classes(["heading"]).build());
    let text = "If your keyring asks for its password, enter it.";
    let text = gtk::Label::builder().label(text).wrap(true).css_classes(["dimmed"]).build();
    content.append(&text);
    let waiting = adw::Dialog::builder().can_close(false).child(&content).build();
    waiting.present(Some(parent));
    waiting
}

fn leave(parent: &gtk::Widget, account: &Rc<dyn Account>, agents: &mcp::Host, done: Rc<dyn Fn()>) {
    let waiting = show_that_it_goes_on(parent);
    // What an agent changes from now on would be lost.
    agents.set_paused(true);
    let agents = agents.clone();
    let reply = account.sign_out();
    let parent = parent.clone();
    glib::spawn_future_local(async move {
        let result = reply.await;
        waiting.force_close();
        match result {
            Ok(()) => done(),
            Err(error) => {
                agents.set_paused(false);
                let problem = adw::AlertDialog::builder()
                    .heading("Not signed out")
                    .body(error.to_string())
                    .build();
                problem.add_response("close", "Close");
                problem.present(Some(&parent));
            }
        }
    });
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use super::*;

    #[test]
    fn cap_sign_in__sign_out_says_how_many_edits_would_be_lost() {
        let (heading, body) = words(3);
        assert_eq!(heading, "Sign out and lose 3 edits?");
        assert!(body.starts_with("3 edits are not in Wrike yet. They would be lost."), "{body}");
        assert!(words(1).1.starts_with("1 edit is not in Wrike yet. It would be lost."));
        assert!(!words(0).1.contains("lost"));
    }

    #[test]
    fn cap_sign_in__sign_out_says_what_it_does_not_remove() {
        let place = |name: &str| PathBuf::from("/data/shrike/set-aside").join(name);
        assert_eq!(Kept::new(&[]), None);
        let one = Kept::new(&[place("2026-05-12-1")]).map(|kept| kept.stays());
        let one = one.unwrap_or_default();
        assert!(one.starts_with("1 copy of old data that could not be opened stays in /data/"));
        assert!(one.contains("edits that Wrike does not have"), "{one}");
        let two = Kept::new(&[place("2026-05-12-1"), place("2026-05-13-1")]);
        let two = two.map(|kept| kept.stays()).unwrap_or_default();
        assert!(two.starts_with("2 copies of old data that could not be opened stay in "), "{two}");
        assert!(two.contains("/data/shrike/set-aside. "), "{two}");
    }
}
