//! Signing out: asks first, and says what would be lost.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use ui_kit::format;

use crate::account::Account;

/// Asks whether to sign out. `review` shows the edits that would be lost. `done` is called when
/// everything of the account is gone.
pub fn ask(
    parent: &gtk::Widget,
    account: &Rc<dyn Account>,
    review: Rc<dyn Fn()>,
    done: Rc<dyn Fn()>,
) {
    let unsent = account.unsent();
    let (heading, body) = words(unsent);
    let dialog = adw::AlertDialog::builder().heading(heading).body(body).build();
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
    let (place, account) = (parent.clone(), account.clone());
    dialog.connect_response(None, move |_, response| match response {
        "review" => review(),
        // More may have failed while the question was open.
        "sign-out" if account.unsent() > unsent => {
            ask(&place, &account, review.clone(), done.clone());
        }
        "sign-out" => leave(&place, &account, done.clone()),
        _ => {}
    });
    dialog.present(Some(parent));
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

/// Signs out, and stays in front meanwhile: whatever is edited now would be lost.
fn leave(parent: &gtk::Widget, account: &Rc<dyn Account>, done: Rc<dyn Fn()>) {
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
    let reply = account.sign_out();
    let parent = parent.clone();
    glib::spawn_future_local(async move {
        let result = reply.await;
        waiting.force_close();
        match result {
            Ok(()) => done(),
            Err(error) => {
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
}
