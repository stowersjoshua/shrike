//! The bar above the content: history, title, view switcher, sync state and New task.

use adw::prelude::*;
use gtk::{gio, glib};
use model::{SyncPhase, SyncStatus};
use ui_kit::{Clock, describe, format, icon_button};

#[derive(Clone, Debug)]
pub struct Header {
    pub bar: adw::HeaderBar,
    pub switcher: adw::InlineViewSwitcher,
    /// Shown while the sidebar, which has the same command in its menu, is not.
    pub sidebar: gtk::Button,
    pub location: gtk::Label,
    pub sync_text: gtk::Label,
    pub new_text: gtk::Label,
    content: gtk::CenterBox,
    title: gtk::Label,
    star: gtk::Image,
    sync_icon: gtk::Image,
    sync_menu: gio::Menu,
    sync_button: gtk::MenuButton,
    clock: Clock,
}

impl Header {
    pub fn new(stack: &adw::ViewStack, clock: &Clock) -> Self {
        let sidebar = icon_button("sidebar-show-symbolic", "Show or hide the sidebar");
        sidebar.set_action_name(Some("win.toggle-sidebar"));
        sidebar.set_widget_name("toggle-sidebar");
        let back = icon_button("go-previous-symbolic", "Back");
        back.set_action_name(Some("win.back"));
        back.set_widget_name("back");
        let forward = icon_button("go-next-symbolic", "Forward");
        forward.set_action_name(Some("win.forward"));
        forward.set_widget_name("forward");
        let history = gtk::Box::builder().css_classes(["history"]).build();
        history.append(&back);
        history.append(&forward);

        let title = gtk::Label::builder()
            .css_classes(["heading"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        title.set_widget_name("page-title");
        let star = gtk::Image::builder()
            .icon_name("star-symbolic")
            .pixel_size(12)
            .css_classes(["dim-icon"])
            .visible(false)
            .build();
        let location = gtk::Label::builder()
            .css_classes(["dimmed"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let place = gtk::Box::new(gtk::Orientation::Horizontal, 7);
        place.add_css_class("location");
        place.append(&title);
        place.append(&star);
        place.append(&location);

        let switcher = adw::InlineViewSwitcher::builder()
            .stack(stack)
            .display_mode(adw::InlineViewSwitcherDisplayMode::Labels)
            .valign(gtk::Align::Center)
            .build();
        switcher.set_widget_name("view-switcher");

        let new_text = gtk::Label::new(Some("New task"));
        let new = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        new.append(&gtk::Image::from_icon_name("list-add-symbolic"));
        new.append(&new_text);
        let new = gtk::Button::builder()
            .child(&new)
            .action_name("win.new-task")
            .tooltip_text("New task")
            .valign(gtk::Align::Center)
            .css_classes(["suggested-action", "new-task"])
            .build();
        new.set_widget_name("new-task");
        describe::set_label(&new, "New task");

        let sync_icon = gtk::Image::from_icon_name("sync-ok-symbolic");
        let sync_text = gtk::Label::builder().css_classes(["dimmed"]).build();
        let sync = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        sync.append(&sync_icon);
        sync.append(&sync_text);
        let sync_menu = gio::Menu::new();
        let sync_button = gtk::MenuButton::builder()
            .child(&sync)
            .menu_model(&sync_menu)
            .valign(gtk::Align::Center)
            .css_classes(["flat", "sync"])
            .build();
        sync_button.set_widget_name("sync");

        let start = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        start.append(&sidebar);
        start.append(&history);
        start.append(&place);
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        end.append(&sync_button);
        end.append(&new);
        // Unlike a header bar, this shortens the title and location before the switcher.
        let content = gtk::CenterBox::builder()
            .start_widget(&start)
            .center_widget(&switcher)
            .end_widget(&end)
            .shrink_center_last(true)
            .build();
        let bar = adw::HeaderBar::builder().show_title(false).build();
        let fill = adw::Bin::builder().child(&content).build();
        fill.set_layout_manager(Some(FillLayout::default()));
        bar.add_css_class("main");
        bar.pack_start(&fill);
        Self {
            bar,
            content,
            sidebar,
            switcher,
            location,
            sync_text,
            new_text,
            title,
            star,
            sync_icon,
            sync_menu,
            sync_button,
            clock: clock.clone(),
        }
    }

    /// The switcher is only for folders.
    pub fn show_switcher(&self, show: bool) {
        // Not through "visible", which the breakpoints control.
        self.content.set_center_widget(show.then_some(&self.switcher));
    }

    pub fn set_place(&self, title: &str, location: &str, starred: bool) {
        self.title.set_text(title);
        self.location.set_text(location);
        self.star.set_visible(starred);
    }

    pub fn set_sync(&self, status: &SyncStatus, attention: usize) {
        let (icon, class, text) = describe_sync(status, attention, &self.clock);
        self.sync_icon.set_icon_name(Some(icon));
        self.sync_icon.set_css_classes(&[class]);
        self.sync_text.set_text(&text);
        let mut lines = vec![text];
        if status.pending > 0 {
            let edits = format::count(status.pending, "edit");
            lines.push(format!("{edits} waiting to be sent"));
        }
        self.sync_button.set_tooltip_text(Some(&lines.join("\n")));
        describe::set_label(&self.sync_button, &lines.join(", "));
        self.sync_menu.remove_all();
        let facts = gio::Menu::new();
        facts.append(Some(&lines.join(" · ")), None);
        self.sync_menu.append_section(None, &facts);
        let actions = gio::Menu::new();
        actions.append(Some("Sync now"), Some("win.sync-now"));
        actions.append(Some("Pending edits"), Some("win.view-pending"));
        self.sync_menu.append_section(None, &actions);
    }
}

/// Icon, its style class, and a few words.
fn describe_sync(
    status: &SyncStatus,
    attention: usize,
    clock: &Clock,
) -> (&'static str, &'static str, String) {
    match &status.phase {
        SyncPhase::Idle if attention > 0 => (
            "dialog-warning-symbolic",
            "warning",
            if attention == 1 {
                "1 edit needs you".into()
            } else {
                format!("{attention} edits need you")
            },
        ),
        SyncPhase::Idle => {
            let text = match status.last_success {
                Some(at) => format!("Synced {}", format::ago(at, clock.timestamp())),
                None => "Not synced yet".into(),
            };
            ("sync-ok-symbolic", "success", text)
        }
        SyncPhase::Syncing { done, total: Some(total) } if *total > 0 => {
            let percent = u64::from(*done) * 100 / u64::from(*total);
            ("emblem-synchronizing-symbolic", "dimmed", format!("Syncing {}%", percent.min(100)))
        }
        SyncPhase::Syncing { .. } => {
            ("emblem-synchronizing-symbolic", "dimmed", "Syncing".to_owned())
        }
        SyncPhase::Offline => ("network-offline-symbolic", "dimmed", "Offline".to_owned()),
        SyncPhase::Throttled => ("sync-ok-symbolic", "warning", "Waiting for Wrike".to_owned()),
        SyncPhase::NeedsSignIn => ("dialog-password-symbolic", "error", "Sign in again".to_owned()),
        SyncPhase::Failed { .. } => ("dialog-error-symbolic", "error", "Sync failed".to_owned()),
    }
}

glib::wrapper! {
    /// Asks for all the width there is. A header bar only gives its children what they ask for.
    pub struct FillLayout(ObjectSubclass<imp::FillLayout>) @extends gtk::LayoutManager;
}

impl Default for FillLayout {
    fn default() -> Self {
        glib::Object::new()
    }
}

mod imp {
    use gtk::glib;
    use gtk::prelude::*;
    use gtk::subclass::prelude::*;

    #[derive(Debug, Default)]
    pub struct FillLayout;

    #[glib::object_subclass]
    impl ObjectSubclass for FillLayout {
        const NAME: &'static str = "WrikeClientFillLayout";
        type Type = super::FillLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for FillLayout {}

    impl LayoutManagerImpl for FillLayout {
        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let Some(child) = widget.first_child() else { return (0, 0, -1, -1) };
            let (min, natural, ..) = child.measure(orientation, for_size);
            let wide = orientation == gtk::Orientation::Horizontal;
            (min, if wide { natural.max(10_000) } else { natural }, -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            if let Some(child) = widget.first_child() {
                child.allocate(width, height, baseline, None);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn problems_are_named_before_the_time_of_the_last_sync() {
        let clock = Clock::system();
        let idle = SyncStatus { phase: SyncPhase::Idle, last_success: None, pending: 0 };
        assert_eq!(describe_sync(&idle, 0, &clock).2, "Not synced yet");
        assert_eq!(describe_sync(&idle, 1, &clock).2, "1 edit needs you");
        let syncing = SyncPhase::Syncing { done: 5, total: Some(20) };
        assert_eq!(
            describe_sync(&SyncStatus { phase: syncing, ..idle }, 0, &clock).2,
            "Syncing 25%"
        );
    }
}
