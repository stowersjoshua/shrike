//! Where the form stands: the first window, and the dialog for a new token.

use super::*;
use crate::account::Person;
use crate::sign_out::Kept;

/// The bird that welcomes a new user.
fn welcome() -> gtk::Widget {
    let picture = gtk::Picture::for_resource("/io/github/stowersjoshua/Shrike/welcome.png");
    picture.set_accessible_role(gtk::AccessibleRole::Presentation);
    adw::Clamp::builder()
        .orientation(gtk::Orientation::Vertical)
        .maximum_size(152)
        .tightening_threshold(152)
        .child(&picture)
        .build()
        .upcast()
}

/// Title, a sentence and the form, centered and scrolling in a small window.
fn page(title: &str, text: &str, form: &SignInForm, above: Option<&gtk::Widget>) -> gtk::Widget {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(18)
        .valign(gtk::Align::Center)
        .css_classes(["sign-in-page"])
        .build();
    if let Some(above) = above {
        content.append(above);
    }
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
    let welcome = welcome();
    let content = adw::ToolbarView::builder()
        .content(&page(
            "Connect to Wrike",
            "Your tasks are kept on this computer, so everything opens at once and works offline.",
            &form,
            Some(&welcome),
        ))
        .build();
    content.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    let (place, kept, picture) = (content.downgrade(), Kept::of(account), welcome.clone());
    glib::spawn_future_local(async move {
        if let (Some(kept), Some(content)) = (kept.await, place.upgrade()) {
            content.add_top_bar(&kept.banner());
            // The banner takes the room of the picture.
            picture.set_visible(false);
        }
    });
    let window = crate::small_window(app, &content);
    window.set_widget_name("sign-in");
    // The form comes first where there is no room for both.
    let low = ui_kit::max_height(&window, 720.0);
    low.add_setter(&welcome, "visible", Some(&false.to_value()));
    window.add_breakpoint(low);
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
    let scroller = page("Sign in again", &text, &form, None);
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
