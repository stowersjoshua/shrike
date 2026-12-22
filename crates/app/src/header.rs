//! The bar above the content: history, title, view switcher, sync state and New task.

use adw::prelude::*;
use gtk::glib;
use ui_kit::{Clock, describe, icon_button, max_width};

use crate::sync_button::SyncButton;

/// What the sidebar's button does while the sidebar is not shown.
const SHOW_SIDEBAR: &str = "Show the sidebar";

#[derive(Clone, Debug)]
pub struct Header {
    pub bar: adw::HeaderBar,
    pub switcher: adw::InlineViewSwitcher,
    /// Shown while the sidebar, which has the same command in its menu, is not.
    pub sidebar: gtk::Button,
    pub location: gtk::Label,
    pub sync: SyncButton,
    pub new_text: gtk::Label,
    content: gtk::CenterBox,
    title: gtk::Label,
    star: gtk::Image,
}

impl Header {
    pub fn new(stack: &adw::ViewStack, clock: &Clock) -> Self {
        let sidebar = icon_button("sidebar-show-symbolic", SHOW_SIDEBAR);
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

        let sync = SyncButton::new(clock);

        let start = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        start.append(&sidebar);
        start.append(&history);
        start.append(&place);
        let end = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        end.append(sync.widget());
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
        Self { bar, content, sidebar, switcher, location, sync, new_text, title, star }
    }

    /// Lets go of what is least needed when the content gets narrow. The view switcher goes to
    /// `bottom`, and `views` stays a command.
    pub fn adapt(
        &self,
        content: &adw::BreakpointBin,
        bottom: &adw::ViewSwitcherBar,
        views: &gtk::Widget,
    ) {
        let location = self.location.upcast_ref::<gtk::Widget>();
        let (status, problems) =
            (self.sync.text.upcast_ref(), self.sync.problems_text.upcast_ref());
        let new = self.new_text.upcast_ref();
        // Where one is matters more than that all is well.
        let wide = max_width(content, 980.0);
        let medium = max_width(content, 810.0);
        let small = max_width(content, 700.0);
        let narrow = max_width(content, 560.0);
        for (breakpoint, hidden) in [
            (&wide, &[location, status][..]),
            (&medium, &[location, status, problems]),
            (&small, &[location, status, problems, new]),
            (&narrow, &[location, status, problems, new, self.switcher.upcast_ref()]),
        ] {
            for widget in hidden {
                breakpoint.add_setter(*widget, "visible", Some(&false.to_value()));
            }
        }
        narrow.add_setter(bottom, "reveal", Some(&true.to_value()));
        narrow.add_setter(views, "visible", Some(&false.to_value()));
        for breakpoint in [&small, &narrow] {
            let (sync, again) = (self.sync.clone(), self.sync.clone());
            breakpoint.connect_apply(move |_| sync.set_narrow(true));
            breakpoint.connect_unapply(move |_| again.set_narrow(false));
        }
        for breakpoint in [wide, medium, small, narrow] {
            content.add_breakpoint(breakpoint);
        }
    }

    /// Shows the sidebar's button if it is needed, and says what it does now.
    pub fn sidebar_changed(&self, split: &adw::OverlaySplitView) {
        let is_shown = split.shows_sidebar();
        self.sidebar.set_visible(split.is_collapsed() || !is_shown);
        let label = if is_shown { "Hide the sidebar" } else { SHOW_SIDEBAR };
        self.sidebar.set_tooltip_text(Some(label));
        describe::set_label(&self.sidebar, label);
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
        const NAME: &'static str = "ShrikeFillLayout";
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
