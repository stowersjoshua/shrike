//! What to show instead of content, and above it: empty pages, notices, key hints.

use gtk::glib;
use gtk::prelude::*;
use model::{Filter, Scope};

use crate::{Draft, LiveData, ViewContext, ViewKind, describe};

/// A page for when there is nothing to show. Say why.
pub fn empty_state(icon: &str, title: &str, description: &str) -> adw::StatusPage {
    adw::StatusPage::builder()
        .icon_name(icon)
        .title(glib::markup_escape_text(title))
        .description(glib::markup_escape_text(description))
        .css_classes(["compact"])
        .build()
}

/// Adds the way out to an empty page, such as "Clear filters".
pub fn add_way_out(page: &adw::StatusPage, label: &str, run: impl Fn() + 'static) {
    let button = gtk::Button::builder()
        .label(label)
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    button.connect_clicked(move |_| run());
    page.set_child(Some(&button));
}

/// For [`crate::Load::Failed`], with a button that reads the tasks again.
pub fn load_failed(data: &LiveData, error: &str) -> adw::StatusPage {
    let page = empty_state("dialog-error-symbolic", "Could not load the tasks", error);
    let data = data.clone();
    add_way_out(&page, "Try again", move || data.reload());
    page
}

/// Says why a view has no task to show, and offers the way out: a new task, no filter, or the
/// completed ones.
pub fn nothing_to_show(context: &ViewContext, kind: ViewKind) -> adw::StatusPage {
    let options = context.options.clone();
    let has_tasks = !context.data.tasks().tasks.is_empty();
    if has_tasks && options.get().filter != Filter::default() {
        let text = "There are tasks here, but the filter hides all of them.";
        let page = empty_state("edit-find-symbolic", "Nothing matches the filter", text);
        add_way_out(&page, "Clear filters", move || {
            options.update(|settings| settings.filter = Filter::default());
        });
        page
    } else if kind == ViewKind::MyWork {
        let text = "Active tasks that are assigned to you appear here.";
        empty_state("object-select-symbolic", "Nothing to do", text)
    } else if has_tasks {
        let text = "Completed and canceled tasks are hidden.";
        let page = empty_state("object-select-symbolic", "Everything is done", text);
        add_way_out(&page, "Show completed tasks", move || {
            options.update(|settings| settings.show_completed = true);
        });
        page
    } else {
        let page = empty_state(kind.icon(), "No tasks yet", "New tasks appear here.");
        let navigate = context.navigate.clone();
        let folder = match context.data.scope() {
            Some(Scope::Folder(id)) => Some(id),
            _ => None,
        };
        add_way_out(&page, "New task", move || {
            navigate.new_task(Draft { folder, ..Draft::default() });
        });
        page
    }
}

/// A bar above the content for a state that lasts, such as being offline.
#[derive(Clone, Debug, Default)]
pub struct Notice {
    banner: adw::Banner,
}

impl Notice {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.banner.upcast_ref()
    }

    /// Shows the text. The button activates the action, such as `win.sync-now`.
    pub fn show(&self, text: &str, button: Option<(&str, &str)>) {
        self.banner.set_title(&glib::markup_escape_text(text));
        self.banner.set_button_label(button.map(|(label, _)| label));
        self.banner.set_action_name(button.map(|(_, action)| action));
        self.banner.set_revealed(true);
    }

    pub fn hide(&self) {
        self.banner.set_revealed(false);
    }
}

/// Keys as small caps next to a command: "Ctrl K". Takes a GTK accelerator, `<Control>k`.
#[derive(Clone, Debug)]
pub struct KeyHint {
    root: gtk::Label,
}

impl KeyHint {
    pub fn new(accelerator: &str) -> Self {
        let root =
            gtk::Label::builder().css_classes(["key-hint"]).valign(gtk::Align::Center).build();
        let this = Self { root };
        this.set(accelerator);
        this
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    /// An empty accelerator hides it.
    pub fn set(&self, accelerator: &str) {
        self.root.set_text(&key_text(accelerator));
        self.root.set_visible(!accelerator.is_empty());
    }
}

/// `<Shift><Control>f` as "Ctrl Shift F".
pub fn key_text(accelerator: &str) -> String {
    let mut rest = accelerator;
    let mut modifiers = Vec::new();
    while let Some((modifier, after)) = rest.strip_prefix('<').and_then(|r| r.split_once('>')) {
        modifiers.push(match modifier {
            "Control" | "Ctrl" | "Primary" => (0, "Ctrl"),
            "Alt" => (1, "Alt"),
            "Shift" => (2, "Shift"),
            _ => (3, "Super"),
        });
        rest = after;
    }
    modifiers.sort_unstable();
    let key = match rest {
        "Return" | "KP_Enter" => "Enter".to_owned(),
        "Left" => "←".into(),
        "Right" => "→".into(),
        "Up" => "↑".into(),
        "Down" => "↓".into(),
        "comma" => ",".into(),
        "question" => "?".into(),
        "bracketleft" => "[".into(),
        "bracketright" => "]".into(),
        "plus" => "+".into(),
        "minus" => "−".into(),
        "space" => "Space".into(),
        "Escape" => "Esc".into(),
        key if key.chars().count() == 1 => key.to_uppercase(),
        key => key.into(),
    };
    modifiers.into_iter().map(|(_, name)| name).chain([key.as_str()]).collect::<Vec<_>>().join(" ")
}

/// A flat button with an icon. `label` is its tooltip and accessible name.
pub fn icon_button(icon: &str, label: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(label)
        .css_classes(["flat"])
        .valign(gtk::Align::Center)
        .build();
    describe::set_label(&button, label);
    button
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_read_like_on_a_keyboard() {
        assert_eq!(key_text("<Control>k"), "Ctrl K");
        assert_eq!(key_text("<Shift><Control>f"), "Ctrl Shift F");
        assert_eq!(key_text("<Alt>Left"), "Alt ←");
        assert_eq!(key_text("F9"), "F9");
    }
}
