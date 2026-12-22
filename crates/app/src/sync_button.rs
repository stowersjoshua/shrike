//! The state of the sync in the header: a few quiet words, and the details on a click.

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use model::{SyncPhase, SyncStatus};
use ui_kit::{Clock, LiveData, Notice, describe, format};

/// Edits that need the user are a button of their own, so that they never hide how the sync is
/// doing, and one click leads to them.
#[derive(Clone, Debug)]
pub struct SyncButton {
    root: gtk::Box,
    /// Hidden where there is little room. The icons stay.
    pub text: gtk::Label,
    pub problems_text: gtk::Label,
    icon: gtk::Image,
    button: gtk::MenuButton,
    problems: gtk::Button,
    details: Details,
    clock: Clock,
    narrow: Rc<Cell<bool>>,
    /// All is well, so in a narrow window the edits that need the user go first.
    is_quiet: Rc<Cell<bool>>,
}

/// What the popover says.
#[derive(Clone, Debug)]
struct Details {
    title: gtk::Label,
    about: gtk::Label,
    last: gtk::Label,
    waiting: gtk::Label,
    problems: gtk::Label,
    sync_now: gtk::Button,
}

impl SyncButton {
    pub fn new(clock: &Clock) -> Self {
        let (icon, text, content) = icon_and_text();
        let (details, popover) = Details::new();
        let button = gtk::MenuButton::builder()
            .child(&content)
            .popover(&popover)
            .valign(gtk::Align::Center)
            .css_classes(["flat", "sync"])
            .build();
        button.set_widget_name("sync");

        let (problems_icon, problems_text, content) = icon_and_text();
        problems_icon.set_icon_name(Some("dialog-warning-symbolic"));
        problems_icon.set_css_classes(&["warning"]);
        let problems = gtk::Button::builder()
            .child(&content)
            .action_name("win.view-pending")
            .valign(gtk::Align::Center)
            .css_classes(["flat", "sync"])
            .visible(false)
            .build();
        problems.set_widget_name("problems");

        let root = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        root.append(&problems);
        root.append(&button);
        Self {
            root,
            text,
            problems_text,
            icon,
            button,
            problems,
            details,
            clock: clock.clone(),
            narrow: Rc::default(),
            is_quiet: Rc::default(),
        }
    }

    pub fn widget(&self) -> &gtk::Widget {
        self.root.upcast_ref()
    }

    /// There is no room for two icons beside the title.
    pub fn set_narrow(&self, narrow: bool) {
        self.narrow.set(narrow);
        self.make_room();
    }

    fn make_room(&self) {
        let spare = self.narrow.get() && self.is_quiet.get() && self.problems.is_visible();
        self.button.set_visible(!spare);
    }

    /// Shows how the sync is doing, and how many edits need the user.
    pub fn set(&self, data: &LiveData) {
        let (status, attention) = (&data.sync(), data.attention());
        let look = Look::of(status, &self.clock, data.is_connecting());
        if self.text.text() != look.text {
            tracing::debug!(state = look.text, attention, "sync");
        }
        self.icon.set_icon_name(Some(look.icon));
        self.icon.set_css_classes(&[look.class]);
        self.text.set_text(&look.text);
        self.button.set_tooltip_text(Some(&look.text));
        describe::set_label(&self.button, &look.text);

        self.problems.set_visible(attention > 0);
        self.is_quiet.set(status.phase == SyncPhase::Idle);
        self.make_room();
        let need = if attention == 1 {
            "1 edit needs you"
        } else {
            &format!("{attention} edits need you")
        };
        self.problems_text.set_text(need);
        self.problems.set_tooltip_text(Some(need));
        describe::set_label(&self.problems, need);

        let edits = |n| if n == 0 { "None".to_owned() } else { format::count(n, "edit") };
        let details = &self.details;
        details.title.set_text(look.title);
        let is_ahead = status.phase == SyncPhase::Idle && status.pending + attention > 0;
        details.about.set_text(if is_ahead {
            "Tasks with a change that is not in Wrike yet have a mark."
        } else {
            &look.about
        });
        details.last.set_text(&match status.last_success {
            Some(at) => format::ago(at, self.clock.timestamp()),
            None => "Never".into(),
        });
        details.waiting.set_text(&edits(status.pending));
        details.problems.set_text(&edits(attention));
        details.sync_now.set_sensitive(!matches!(status.phase, SyncPhase::Syncing { .. }));
    }
}

fn icon_and_text() -> (gtk::Image, gtk::Label, gtk::Box) {
    let icon = gtk::Image::new();
    let text = gtk::Label::builder().css_classes(["dimmed"]).build();
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 5);
    content.append(&icon);
    content.append(&text);
    (icon, text, content)
}

impl Details {
    fn new() -> (Self, gtk::Popover) {
        let title = gtk::Label::builder().xalign(0.0).css_classes(["heading"]).build();
        let about = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .width_chars(32)
            .max_width_chars(32)
            .css_classes(["dimmed"])
            .build();
        let facts = gtk::Grid::builder().column_spacing(18).row_spacing(4).build();
        let fact = |at: i32, name: &str| {
            let name =
                gtk::Label::builder().label(name).xalign(0.0).css_classes(["dimmed"]).build();
            let value = gtk::Label::builder().xalign(0.0).hexpand(true).build();
            facts.attach(&name, 0, at, 1, 1);
            facts.attach(&value, 1, at, 1, 1);
            value
        };
        let last = fact(0, "Last synced");
        let waiting = fact(1, "Waiting to be sent");
        let problems = fact(2, "Need a decision");

        let sync_now = gtk::Button::builder().label("Sync now").action_name("win.sync-now").build();
        let pending =
            gtk::Button::builder().label("Pending edits").action_name("win.view-pending").build();
        let buttons = gtk::Box::builder().spacing(8).homogeneous(true).build();
        buttons.append(&sync_now);
        buttons.append(&pending);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .css_classes(["sync-details"])
            .build();
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.append(&title);
        text.append(&about);
        content.append(&text);
        content.append(&facts);
        content.append(&buttons);
        let popover = gtk::Popover::builder().child(&content).build();
        popover.set_widget_name("sync-details");
        // "Sync now" leaves it open, because it shows the progress.
        let weak = popover.downgrade();
        pending.connect_clicked(move |_| {
            if let Some(popover) = weak.upgrade() {
                popover.popdown();
            }
        });
        (Self { title, about, last, waiting, problems, sync_now }, popover)
    }
}

/// How a state of the sync is shown.
#[derive(Debug)]
struct Look {
    icon: &'static str,
    class: &'static str,
    /// Beside the icon.
    text: String,
    /// In the popover, with one sentence about what it means.
    title: &'static str,
    about: String,
}

impl Look {
    fn of(status: &SyncStatus, clock: &Clock, is_connecting: bool) -> Self {
        let look = |icon, class, title: &'static str, about: &str| Self {
            icon,
            class,
            text: title.to_owned(),
            title,
            about: about.to_owned(),
        };
        let is_first = status.last_success.is_none();
        match &status.phase {
            _ if is_connecting => {
                let about = "Everything on this computer can be used already.";
                look("syncing-symbolic", "dimmed", "Connecting", about)
            }
            SyncPhase::Syncing { done, .. } if is_first => {
                let about = "Everything is loaded from Wrike once. You can work with what is here \
                             already.";
                let mut look = look("syncing-symbolic", "dimmed", "First sync", about);
                if *done > 0 {
                    look.text = format!("Getting tasks: {}", grouped(*done));
                }
                look
            }
            SyncPhase::Idle => match status.last_success {
                Some(at) => Self {
                    text: format!("Synced {}", format::ago(at, clock.timestamp())),
                    ..look(
                        "sync-ok-symbolic",
                        "success",
                        "Synced",
                        "What you see is what Wrike has.",
                    )
                },
                None => look(
                    "sync-ok-symbolic",
                    "dimmed",
                    "Not synced yet",
                    "The first sync has not finished.",
                ),
            },
            SyncPhase::Syncing { done, total } => {
                let about = "You can keep working in the meantime.";
                let mut look = look("syncing-symbolic", "dimmed", "Syncing", about);
                if let Some(total) = total.filter(|total| *total > 0) {
                    let percent = u64::from(*done) * 100 / u64::from(total);
                    look.text = format!("Syncing {}%", percent.min(100));
                }
                look
            }
            SyncPhase::Offline => {
                let about = "Everything you change is kept and sent later.";
                let mut look = look("network-offline-symbolic", "dimmed", "Offline", about);
                if status.pending > 0 {
                    look.text =
                        format!("Offline, {} waiting", format::count(status.pending, "edit"));
                }
                look
            }
            SyncPhase::Throttled => look(
                "sync-ok-symbolic",
                "warning",
                "Waiting for Wrike",
                "Wrike asked for fewer requests. The sync goes on by itself.",
            ),
            SyncPhase::NeedsSignIn => look(
                "dialog-password-symbolic",
                "error",
                "Sign in again",
                "Wrike needs a new access token. Your edits are kept, and sent after that.",
            ),
            SyncPhase::Failed { message } => {
                look("dialog-error-symbolic", "error", "Sync failed", message)
            }
        }
    }
}

/// 12345 as "12,345".
fn grouped(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The bar above the content, for what the user has to know or can do something about.
pub fn show_notice(notice: &Notice, data: &LiveData) {
    match data.sync().phase {
        _ if data.is_connecting() => notice.hide(),
        SyncPhase::Syncing { .. } if !data.is_complete() => notice.show(
            "Loading your tasks for the first time. You can already work with what is here.",
            Some(("Choose spaces", "win.choose-spaces")),
        ),
        SyncPhase::Offline => {
            notice.show("You are offline. Everything you change is kept and sent later.", None);
        }
        SyncPhase::NeedsSignIn => notice.show(
            "Wrike needs a new access token. Your edits are kept.",
            Some(("Enter a new token", "win.sign-in")),
        ),
        SyncPhase::Failed { message } => {
            notice.show(&format!("Sync failed: {message}"), Some(("Try again", "win.sync-now")));
        }
        SyncPhase::Idle | SyncPhase::Syncing { .. } | SyncPhase::Throttled => notice.hide(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_state_of_the_sync_in_a_few_words() {
        let clock = Clock::system();
        let text = |phase, last_success, pending| {
            Look::of(&SyncStatus { phase, last_success, pending }, &clock, false).text
        };
        let now = clock.timestamp();
        assert_eq!(text(SyncPhase::Idle, None, 0), "Not synced yet");
        let earlier = now - jiff::SignedDuration::from_secs(300);
        assert_eq!(text(SyncPhase::Idle, Some(earlier), 2), "Synced 5 min ago");
        let part = SyncPhase::Syncing { done: 8, total: Some(20) };
        assert_eq!(text(part, Some(now), 0), "Syncing 40%");
        assert_eq!(text(SyncPhase::Syncing { done: 0, total: None }, Some(now), 0), "Syncing");
        assert_eq!(text(SyncPhase::Syncing { done: 0, total: None }, None, 0), "First sync");
        let many = SyncPhase::Syncing { done: 12_345, total: None };
        assert_eq!(text(many, None, 0), "Getting tasks: 12,345");
        let unknown = SyncStatus { phase: SyncPhase::Offline, last_success: None, pending: 0 };
        assert_eq!(Look::of(&unknown, &clock, true).text, "Connecting");
        assert_eq!(text(SyncPhase::Offline, Some(now), 0), "Offline");
        assert_eq!(text(SyncPhase::Offline, Some(now), 3), "Offline, 3 edits waiting");
        assert_eq!(text(SyncPhase::NeedsSignIn, Some(now), 3), "Sign in again");
    }
}
