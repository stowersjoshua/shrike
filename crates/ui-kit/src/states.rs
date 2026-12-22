//! What to show instead of content, and above it: empty pages, notices, key hints.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;

use gtk::glib;
use gtk::prelude::*;
use model::{Filter, Scope, SyncPhase};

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
    way_out(page, label).connect_clicked(move |_| run());
}

/// The same for something that the application does, such as `win.sync-now`.
fn add_action(page: &adw::StatusPage, label: &str, action: &str) {
    way_out(page, label).set_action_name(Some(action));
}

fn way_out(page: &adw::StatusPage, label: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .label(label)
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    page.set_child(Some(&button));
    button
}

/// For [`crate::Load::Failed`], with a button that reads the tasks again.
pub fn load_failed(data: &LiveData, error: &str) -> adw::StatusPage {
    let page = empty_state("dialog-error-symbolic", "Could not load the tasks", error);
    let data = data.clone();
    add_way_out(&page, "Try again", move || data.reload());
    page
}

/// Why a view has nothing to show.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Reason {
    Filtered,
    /// The user left out the space.
    NotSynced,
    /// The first sync has not finished, so there may be tasks.
    NotLoaded(SyncPhase, bool),
    NothingToDo,
    AllDone,
    NoTasks,
}

impl Reason {
    fn of(context: &ViewContext, kind: ViewKind) -> Self {
        let data = &context.data;
        let has_tasks = !data.tasks().tasks.is_empty();
        if has_tasks && context.options.get().filter != Filter::default() {
            Self::Filtered
        } else if !has_tasks && is_left_out(data) {
            Self::NotSynced
        } else if !has_tasks && !data.is_complete() {
            Self::NotLoaded(data.sync().phase, data.is_connecting())
        } else if kind == ViewKind::MyWork {
            Self::NothingToDo
        } else if has_tasks {
            Self::AllDone
        } else {
            Self::NoTasks
        }
    }
}

/// Whether what is shown is only in spaces that are not kept on this computer.
fn is_left_out(data: &LiveData) -> bool {
    let catalog = data.catalog();
    let folder = match data.scope() {
        Some(Scope::Folder(folder)) => folder,
        Some(Scope::MyWork) => return !catalog.spaces.is_empty() && catalog.synced.is_empty(),
        None => return false,
    };
    let mut above = vec![folder];
    let mut seen = HashSet::from([folder]);
    let mut spaces = Vec::new();
    while let Some(id) = above.pop() {
        if catalog.spaces.contains(&id) {
            spaces.push(id);
        }
        let parents = catalog.folders.get(&id).map(|folder| folder.parents.as_slice());
        above.extend(parents.unwrap_or_default().iter().filter(|id| seen.insert(**id)));
    }
    !spaces.is_empty() && !spaces.iter().any(|space| catalog.synced.contains(space))
}

/// If a list without tasks does not mean that there are none, a title and a sentence that say why:
/// the first sync has not finished, or the user left out the space. Otherwise `None`.
pub fn why_missing(data: &LiveData) -> Option<(&'static str, String)> {
    if is_left_out(data) {
        let text = match data.scope() {
            Some(Scope::MyWork) => "You left out all spaces, so your tasks are only in Wrike.",
            _ => "You left out this space, so its tasks are only in Wrike.",
        };
        return Some(("Not kept on this computer", text.to_owned()));
    }
    if data.is_complete() {
        return None;
    }
    if data.is_connecting() {
        return Some(("Connecting to Wrike", "Tasks appear here in a moment.".to_owned()));
    }
    Some(match data.sync().phase {
        SyncPhase::Idle | SyncPhase::Syncing { .. } => (
            "Tasks are still on their way",
            "This is the first sync. What belongs here appears by itself.".to_owned(),
        ),
        SyncPhase::Offline => (
            "Not loaded yet",
            "There is no connection to Wrike. What belongs here appears once there is one."
                .to_owned(),
        ),
        SyncPhase::Throttled => (
            "Tasks are still on their way",
            "Wrike asked for fewer requests. The first sync goes on by itself in a moment."
                .to_owned(),
        ),
        SyncPhase::NeedsSignIn => (
            "Not loaded yet",
            "Wrike no longer accepts the access token, so the first sync could not finish."
                .to_owned(),
        ),
        SyncPhase::Failed { message } => ("Not loaded yet", message),
    })
}

/// Says why a view has no task to show, and offers the way out: a new task, no filter, or the
/// completed ones. The page follows the first sync by itself.
pub fn nothing_to_show(context: &ViewContext, kind: ViewKind) -> adw::StatusPage {
    let page = empty_state("", "", "");
    let shown = Rc::new(RefCell::new(None));
    let update = {
        let (context, page) = (context.clone(), page.downgrade());
        move || {
            let Some(page) = page.upgrade() else { return };
            let reason = Reason::of(&context, kind);
            if shown.borrow().as_ref() != Some(&reason) {
                explain(&page, &context, kind, &reason);
                shown.replace(Some(reason));
            }
        }
    };
    update();
    context.data.on_sync(update.clone()).tie(&page);
    context.data.on_catalog(update).tie(&page);
    page
}

fn explain(page: &adw::StatusPage, context: &ViewContext, kind: ViewKind, reason: &Reason) {
    let options = context.options.clone();
    let say = |icon: &str, title: &str, description: &str| {
        page.set_icon_name(Some(icon));
        page.set_title(&glib::markup_escape_text(title));
        page.set_description(Some(&glib::markup_escape_text(description)));
        page.set_child(gtk::Widget::NONE);
    };
    match reason {
        Reason::Filtered => {
            let text = "There are tasks here, but the filter hides all of them.";
            say("edit-find-symbolic", "Nothing matches the filter", text);
            add_way_out(page, "Clear filters", move || {
                options.update(|settings| settings.filter = Filter::default());
            });
        }
        Reason::NotSynced => {
            let (title, text) = why_missing(&context.data).unwrap_or_default();
            say("space-symbolic", title, &text);
            add_action(page, "Choose spaces", "win.choose-spaces");
        }
        Reason::NotLoaded(phase, _) => {
            let (title, text) = why_missing(&context.data).unwrap_or_default();
            let icon = match phase {
                SyncPhase::NeedsSignIn => "dialog-password-symbolic",
                SyncPhase::Failed { .. } => "dialog-error-symbolic",
                SyncPhase::Offline if !context.data.is_connecting() => "network-offline-symbolic",
                _ => "syncing-symbolic",
            };
            say(icon, title, &text);
            match phase {
                SyncPhase::NeedsSignIn => add_action(page, "Enter a new token", "win.sign-in"),
                SyncPhase::Failed { .. } => add_action(page, "Try again", "win.sync-now"),
                _ => {}
            }
        }
        Reason::NothingToDo => {
            let text = "Active tasks that are assigned to you appear here.";
            say("object-select-symbolic", "Nothing to do", text);
        }
        Reason::AllDone => {
            let text = "Completed and canceled tasks are hidden.";
            say("object-select-symbolic", "Everything is done", text);
            add_way_out(page, "Show completed tasks", move || {
                options.update(|settings| settings.show_completed = true);
            });
        }
        Reason::NoTasks => {
            say(kind.icon(), "No tasks yet", "New tasks appear here.");
            let navigate = context.navigate.clone();
            let folder = match context.data.scope() {
                Some(Scope::Folder(id)) => Some(id),
                _ => None,
            };
            add_way_out(page, "New task", move || {
                navigate.new_task(Draft { folder, ..Draft::default() });
            });
        }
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
