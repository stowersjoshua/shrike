//! Asks for the address and the access token, at the first start and when a token stopped working.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::accessible::{Property, State};
use gtk::{gio, glib};
use model::Backend;
use runtime::AccountError;
use ui_kit::{announce, describe};

use crate::account::{Account, Person};
use crate::sign_out::Kept;

const USUAL_ADDRESS: &str = "www.wrike.com";
const ADDRESS_HINT: &str = "What your browser shows while Wrike is open, such as app-eu.wrike.com. \
                            You can paste a whole link.";
const TOKEN_HINT: &str = "It is like a password: whoever has it can see and change everything that \
                          you can. It is kept in your keyring and nowhere else.";

/// What to do with the backend after signing in.
type Done = Box<dyn Fn(Arc<dyn Backend>)>;

/// The two fields with everything around them. Clones are the same form.
#[derive(Clone)]
pub struct SignInForm(Rc<Form>);

struct Form {
    root: gtk::Box,
    fields: gtk::Box,
    address: adw::EntryRow,
    address_note: gtk::Label,
    token: adw::PasswordEntryRow,
    token_note: gtk::Label,
    /// For what has to do with neither field.
    problem: gtk::Label,
    connect: gtk::Button,
    checking: gtk::Box,
    checking_text: gtk::Label,
    cancel: gtk::Button,
    account: Rc<dyn Account>,
    /// Signing in for the first time, so that giving up must leave nothing behind.
    is_new: bool,
    /// Counts attempts. The answer to an older one does not matter any more.
    attempt: Cell<u64>,
    turn: Turn,
    done: Done,
}

/// Lets one attempt work after the other. An attempt cannot be stopped halfway, only undone.
struct Turn(async_channel::Sender<()>, async_channel::Receiver<()>);

impl Turn {
    fn new() -> Self {
        let (sender, receiver) = async_channel::bounded(1);
        let this = Self(sender, receiver);
        this.end();
        this
    }

    async fn begin(&self) {
        // The other end is in the same struct, so this cannot fail.
        let _mine = self.1.recv().await;
    }

    fn end(&self) {
        let _given = self.0.try_send(());
    }
}

impl std::fmt::Debug for SignInForm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignInForm").field("is_new", &self.0.is_new).finish_non_exhaustive()
    }
}

impl SignInForm {
    /// `done` gets the backend once the token was accepted and is safe in the keyring.
    pub fn new(account: &Rc<dyn Account>, done: impl Fn(Arc<dyn Backend>) + 'static) -> Self {
        let person = account.person();
        let address = adw::EntryRow::builder()
            .title("Address")
            .text(person.as_ref().map_or_else(|| account.usual_address(), |p| p.host.clone()))
            .input_purpose(gtk::InputPurpose::Url)
            .input_hints(gtk::InputHints::NO_SPELLCHECK)
            .build();
        address.set_widget_name("address");
        let token = adw::PasswordEntryRow::builder().title("Permanent access token").build();
        token.set_widget_name("token");
        if let Some(text) = token.delegate().and_downcast::<gtk::Text>() {
            // This one overwrites its memory when it lets go of it.
            text.set_buffer(&gtk::PasswordEntryBuffer::new());
            text.set_enable_undo(false);
        }
        let connect = gtk::Button::builder()
            .label("Connect")
            .halign(gtk::Align::Center)
            .css_classes(["suggested-action", "pill"])
            .build();
        connect.set_widget_name("connect");
        let form = Rc::new(Form {
            root: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(12)
                .css_classes(["sign-in"])
                .build(),
            fields: gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .css_classes(["fields"])
                .build(),
            address,
            address_note: note(ADDRESS_HINT),
            token,
            token_note: note(TOKEN_HINT),
            problem: note(""),
            connect,
            checking: gtk::Box::builder().spacing(10).halign(gtk::Align::Center).build(),
            checking_text: gtk::Label::new(None),
            cancel: gtk::Button::builder().label("Cancel").css_classes(["pill"]).build(),
            account: account.clone(),
            is_new: person.is_none(),
            attempt: Cell::new(0),
            turn: Turn::new(),
            done: Box::new(done),
        });
        form.lay_out();
        form.connect();
        Self(form)
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.0.root.upcast_ref()
    }

    /// The token is what is always missing.
    pub fn focus(&self) {
        self.0.token.grab_focus();
    }
}

impl Form {
    fn lay_out(&self) {
        self.root.append(&self.steps());
        // Two lists, because Tab only moves between fields that are not in the same one.
        for (field, note) in [
            (self.address.upcast_ref::<gtk::Widget>(), &self.address_note),
            (self.token.upcast_ref(), &self.token_note),
        ] {
            let list = gtk::ListBox::builder()
                .selection_mode(gtk::SelectionMode::None)
                .css_classes(["boxed-list"])
                .build();
            list.append(field);
            self.fields.append(&list);
            self.fields.append(note);
        }
        self.root.append(&self.fields);
        self.problem.set_visible(false);
        self.problem.set_widget_name("problem");
        self.root.append(&self.problem);
        self.root.append(&self.connect);
        self.cancel.set_widget_name("cancel-checking");
        self.checking.append(&adw::Spinner::new());
        self.checking.append(&self.checking_text);
        self.checking.append(&self.cancel);
        self.checking.set_visible(false);
        self.root.append(&self.checking);
    }

    /// How to get a token.
    fn steps(&self) -> gtk::Widget {
        let steps = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .css_classes(["card", "steps"])
            .build();
        let step = |number: &str, text: &str| {
            let line = gtk::Box::builder().spacing(10).build();
            line.append(
                &gtk::Label::builder()
                    .label(number)
                    .valign(gtk::Align::Start)
                    .css_classes(["dimmed", "numeric"])
                    .build(),
            );
            let text = gtk::Label::builder().label(text).wrap(true).xalign(0.0).hexpand(true);
            line.append(&text.build());
            line
        };
        steps.append(&step("1", "Open Wrike's page for access tokens."));
        let open = gtk::Button::builder()
            .label("Open Wrike in the browser")
            .halign(gtk::Align::Start)
            .margin_start(20)
            .build();
        open.set_widget_name("open-wrike");
        let address = self.address.downgrade();
        let problem = self.problem.downgrade();
        open.connect_clicked(move |button| {
            let typed = address.upgrade().map(|row| row.text().to_string()).unwrap_or_default();
            let link = token_page(&typed);
            let window = button.root().and_downcast::<gtk::Window>();
            let problem = problem.clone();
            gtk::UriLauncher::new(&link).launch(
                window.as_ref(),
                gio::Cancellable::NONE,
                move |result| {
                    if let (Err(_), Some(problem)) = (result, problem.upgrade()) {
                        let text = format!("No browser could be opened. Go to {link} yourself.");
                        show(&problem, &text);
                        problem.set_visible(true);
                    }
                },
            );
        });
        steps.append(&open);
        steps.append(&step("2", "Create an app there, with any name, or open one that you have."));
        steps.append(&step(
            "3",
            "Create a permanent access token in it, and copy it. Wrike shows it only once.",
        ));
        steps.upcast()
    }

    fn connect(self: &Rc<Self>) {
        let call = |f: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(this) = weak.upgrade() {
                    f(&this);
                }
            }
        };
        let submit = call(Self::submit);
        self.connect.connect_clicked({
            let submit = submit.clone();
            move |_| submit()
        });
        self.address.connect_entry_activated({
            let submit = submit.clone();
            move |_| submit()
        });
        self.token.connect_entry_activated(move |_| submit());
        let cancel = call(Self::cancel);
        self.cancel.connect_clicked(move |_| cancel());
        let typed = call(Self::forget_problems);
        self.address.connect_changed({
            let typed = typed.clone();
            move |_| typed()
        });
        self.token.connect_changed(move |_| typed());
        let leave = gtk::EventControllerFocus::new();
        let tidy = call(Self::tidy);
        leave.connect_leave(move |_| tidy());
        self.address.add_controller(leave);
        // However the form goes away, the token goes with it.
        let gone = call(|this| {
            this.attempt.set(this.attempt.get() + 1);
            this.token.set_text("");
        });
        self.root.connect_unmap(move |_| gone());
    }

    /// Shows what a pasted link means.
    fn tidy(self: &Rc<Self>) {
        let typed = self.address.text();
        let tidy = server_of(&typed);
        if tidy != typed.as_str() {
            self.address.set_text(&tidy);
        }
    }

    fn submit(self: &Rc<Self>) {
        if self.checking.is_visible() {
            return;
        }
        self.tidy();
        self.forget_problems();
        if self.token.text().trim().is_empty() {
            self.complain(&[Field::Token], "Paste the token here first.");
            return;
        }
        let attempt = self.attempt.get() + 1;
        self.attempt.set(attempt);
        self.set_checking(true);
        let this = self.clone();
        glib::spawn_future_local(async move {
            this.turn.begin().await;
            if this.attempt.get() == attempt {
                let (address, token) = (this.address.text(), this.token.text());
                let answer = this.account.connect(address.into(), token.into()).await;
                this.answered(attempt, answer).await;
            }
            this.turn.end();
        });
    }

    async fn answered(&self, attempt: u64, answer: Result<Arc<dyn Backend>, AccountError>) {
        if self.attempt.get() != attempt {
            // The user gave up in the meantime, so nobody may be signed in now. A new token for an
            // account that is open does no harm.
            if answer.is_ok()
                && self.is_new
                && let Err(error) = self.account.sign_out().await
            {
                tracing::warn!(%error, "signing in was canceled, but the token is still there");
            }
            return;
        }
        match answer {
            Ok(backend) => {
                self.token.set_text("");
                (self.done)(backend);
            }
            Err(error) => {
                self.set_checking(false);
                self.complain(fields_of(&error), &error.to_string());
            }
        }
    }

    fn cancel(self: &Rc<Self>) {
        self.attempt.set(self.attempt.get() + 1);
        self.set_checking(false);
        self.token.grab_focus();
    }

    fn set_checking(&self, on: bool) {
        let had_focus = self.root.focus_child().is_some();
        let host = self.address.text();
        self.checking_text.set_text(&format!("Asking {host}…"));
        self.checking.set_visible(on);
        self.connect.set_visible(!on);
        self.fields.set_sensitive(!on);
        if on && had_focus {
            self.cancel.grab_focus();
        }
        if on {
            announce(&self.root, "Checking the token");
        }
    }

    fn complain(&self, fields: &[Field], text: &str) {
        // Not the text, which has the address.
        tracing::debug!(?fields, "a problem with signing in");
        let place = match fields.first() {
            Some(Field::Address) => &self.address_note,
            Some(Field::Token) => &self.token_note,
            None => &self.problem,
        };
        show(place, text);
        place.set_visible(true);
        for field in fields {
            let row = self.row(*field);
            row.add_css_class("error");
            row.update_state(&[State::Invalid(gtk::AccessibleInvalidState::True)]);
        }
        match fields.first() {
            Some(field) => self.row(*field).grab_focus(),
            None => self.connect.grab_focus(),
        };
        announce(&self.root, text);
    }

    fn row(&self, field: Field) -> &adw::EntryRow {
        match field {
            Field::Address => &self.address,
            Field::Token => self.token.upcast_ref(),
        }
    }

    fn forget_problems(self: &Rc<Self>) {
        for (field, note, hint) in [
            (Field::Address, &self.address_note, ADDRESS_HINT),
            (Field::Token, &self.token_note, TOKEN_HINT),
        ] {
            note.set_text(hint);
            note.remove_css_class("error");
            note.add_css_class("dimmed");
            let row = self.row(field);
            row.remove_css_class("error");
            row.reset_state(gtk::AccessibleState::Invalid);
        }
        self.problem.set_visible(false);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Address,
    Token,
}

/// The fields that can be wrong. The text is shown at the first; none means that it is about
/// something else.
fn fields_of(error: &AccountError) -> &'static [Field] {
    match error {
        AccountError::Address
        | AccountError::Unreachable { .. }
        | AccountError::NotWrike { .. } => &[Field::Address],
        AccountError::Token | AccountError::OtherAccount { .. } | AccountError::TokenMissing => {
            &[Field::Token]
        }
        // Wrike gives the same answer for both.
        AccountError::Refused { .. } => &[Field::Token, Field::Address],
        AccountError::Unavailable
        | AccountError::NoKeyring
        | AccountError::KeyringLocked
        | AccountError::KeyringSilent
        | AccountError::Keyring(_)
        | AccountError::NoHome
        | AccountError::DiskFull(_)
        | AccountError::NotAllowed(_)
        | AccountError::Newer(_)
        | AccountError::Damaged(_)
        | AccountError::Missing
        | AccountError::Storage(_) => &[],
    }
}

fn note(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .css_classes(["dimmed", "caption"])
        .build()
}

fn show(note: &gtk::Label, text: &str) {
    note.set_text(text);
    note.remove_css_class("dimmed");
    note.add_css_class("error");
}

/// The server in what somebody typed or pasted: `https://www.wrike.com/open.htm?id=1` is
/// `www.wrike.com`. Whether it is one of Wrike's is for others to say.
fn server_of(text: &str) -> String {
    let text = text.trim();
    // Only the simulator has such an address, and it needs its port.
    if text.starts_with("http://") {
        return text.to_owned();
    }
    let rest = text.split_once("://").map_or(text, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or_default().to_lowercase()
}

/// Where a token is made, on the server that the user has typed if it is one of Wrike's.
fn token_page(address: &str) -> String {
    let server = server_of(address);
    let is_name = server.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-');
    let server = if is_name && server.ends_with(".wrike.com") { &server } else { USUAL_ADDRESS };
    format!("https://{server}/appconsole.htm?#/api")
}

/// Title, a sentence and the form, centered and scrolling in a small window.
fn page(title: &str, text: &str, form: &SignInForm) -> gtk::Widget {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .valign(gtk::Align::Center)
        .css_classes(["sign-in-page"])
        .build();
    let head = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).build();
    let line = |text: &str, class: &str| {
        gtk::Label::builder()
            .label(text)
            .wrap(true)
            .justify(gtk::Justification::Center)
            .css_classes([class])
            .build()
    };
    let title = line(title, "title-1");
    title.set_accessible_role(gtk::AccessibleRole::Heading);
    title.update_property(&[Property::Level(1)]);
    head.append(&title);
    head.append(&line(text, "body"));
    content.append(&head);
    content.append(form.widget());
    let clamp = adw::Clamp::builder().maximum_size(480).child(&content).build();
    gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::Never)
        .child(&clamp)
        .vexpand(true)
        .build()
        .upcast()
}

/// The window of somebody who is not signed in. It also says where old data is that nothing
/// deletes, because there is no other place for that now.
pub fn window(
    app: &adw::Application,
    account: &Rc<dyn Account>,
    done: impl Fn(Arc<dyn Backend>) + 'static,
) -> adw::ApplicationWindow {
    let form = SignInForm::new(account, done);
    let content = adw::ToolbarView::builder()
        .content(&page(
            "Connect to Wrike",
            "Your tasks are kept on this computer, so everything opens at once and works offline.",
            &form,
        ))
        .build();
    content.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    let (place, kept) = (content.downgrade(), Kept::of(account));
    glib::spawn_future_local(async move {
        if let (Some(kept), Some(content)) = (kept.await, place.upgrade()) {
            content.add_top_bar(&kept.banner());
        }
    });
    let window = crate::small_window(app, &content);
    window.set_widget_name("sign-in");
    form.focus();
    // The window owns the form.
    let keep = RefCell::new(Some(form));
    window.connect_destroy(move |_| drop(keep.take()));
    window
}

/// Asks for a new token for the account that is open. Everything else goes on behind it.
pub fn renew(parent: &impl IsA<gtk::Widget>, account: &Rc<dyn Account>, done: impl Fn() + 'static) {
    let Some(person) = account.person() else { return };
    let dialog = adw::Dialog::builder().title("Enter a new token").content_width(520).build();
    dialog.set_widget_name("renew");
    let close = dialog.downgrade();
    let form = SignInForm::new(account, move |_| {
        if let Some(dialog) = close.upgrade() {
            dialog.close();
        }
        done();
    });
    let text = renew_text(&person);
    let scroller = page("Sign in again", &text, &form);
    if let Some(scroller) = scroller.downcast_ref::<gtk::ScrolledWindow>() {
        scroller.set_propagate_natural_height(true);
    }
    let content = adw::ToolbarView::builder().content(&scroller).build();
    content.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    dialog.set_child(Some(&content));
    adw::prelude::AdwDialogExt::set_focus(&dialog, Some(&form.0.token));
    // The dialog owns the form.
    let keep = RefCell::new(Some(form));
    dialog.connect_closed(move |_| drop(keep.take()));
    describe::set_label(&dialog, "Enter a new token");
    dialog.present(Some(parent));
}

fn renew_text(person: &Person) -> String {
    format!(
        "Enter a new token for {person}. Your edits are kept, and are sent as soon as it works."
    )
}

#[cfg(test)]
#[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_link_is_understood() {
        for typed in [
            "app-eu.wrike.com",
            " App-EU.wrike.com ",
            "https://app-eu.wrike.com/open.htm?id=12",
            "app-eu.wrike.com/workspace.htm#folder/1",
            "https://app-eu.wrike.com?x",
        ] {
            assert_eq!(server_of(typed), "app-eu.wrike.com", "{typed}");
        }
        assert_eq!(server_of("http://127.0.0.1:8765"), "http://127.0.0.1:8765");
        assert_eq!(server_of(""), "");
    }

    #[test]
    fn the_browser_never_goes_anywhere_but_to_wrike() {
        let usual = "https://www.wrike.com/appconsole.htm?#/api";
        let eu = "https://app-eu.wrike.com/appconsole.htm?#/api";
        assert_eq!(token_page("https://app-eu.wrike.com/open.htm?id=12"), eu);
        let others = ["", "example.com", "wrike.com.example.com", "a@b.wrike.com", "evilwrike.com"];
        for other in others {
            assert_eq!(token_page(other), usual, "{other}");
        }
    }

    #[test]
    fn cap_sign_in__bad_token_is_shown_at_both_fields_that_can_be_wrong() {
        let refused = AccountError::Refused { host: "www.wrike.com".to_owned() };
        assert_eq!(fields_of(&refused), [Field::Token, Field::Address]);
        assert!(refused.to_string().contains("token") && refused.to_string().contains("server"));
        assert_eq!(fields_of(&AccountError::Address), [Field::Address]);
        assert_eq!(fields_of(&AccountError::NoKeyring), []);
    }
}
