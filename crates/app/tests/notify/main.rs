//! What the real program puts on the desktop, on a message bus of its own.

#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

#[expect(dead_code, reason = "the tests of the start use the rest")]
#[path = "../start/desktop.rs"]
mod desktop;
mod service;

use std::time::Duration;

use demo::known::tasks;
use desktop::{Desktop, Failure, Home};
use gtk::glib;
use model::TaskId;
use service::{Asked, Bus, GnomeShell, Notifications, Shown};

const ID: &str = "io.github.stowersjoshua.Shrike";
/// The program gathers news for two seconds.
const A_WHILE: Duration = Duration::from_secs(4);

/// Mako and others read the text as markup.
const MARKUP: &[&str] = &["actions", "body", "body-markup"];
const PLAIN: &[&str] = &["actions", "body"];

/// What the program logs when it shows this task.
fn in_view(task: TaskId) -> String {
    format!("in view task=Some({})", task.0)
}

/// The demo, in which colleagues do things after these waits.
fn start(home: &Home, bus: &Bus, news: &str, latency: &str) -> Result<Desktop, Failure> {
    let variables = [
        ("DBUS_SESSION_BUS_ADDRESS", bus.address.as_str()),
        ("SHRIKE_DEMO_NEWS", news),
        ("SHRIKE_DEMO_LATENCY", latency),
    ];
    let mut desktop = Desktop::start(home, &variables, &["--demo"])?;
    desktop.until("first frame")?;
    Ok(desktop)
}

#[test]
fn cap_notifications__once_on_the_desktop_and_a_click_opens_the_task() -> Result<(), Failure> {
    let home = Home::new("news-one")?;
    let bus = Bus::start(&home.data())?;
    let service = Notifications::start(&bus, MARKUP)?;
    let mut desktop = start(&home, &bus, "300", "0")?;
    let shown = service.next_shown()?;
    let expected = Shown {
        number: 1,
        replaces: 0,
        program: "Shrike".to_owned(),
        // The name of the desktop file, which has the same icon.
        icon: Some(ID.to_owned()),
        desktop_file: Some(ID.to_owned()),
        title: "Ines Sato mentioned you".to_owned(),
        body: "Shoreline drift model\n@Ravi Venn is drift &lt; 2 m &amp; falling?".to_owned(),
    };
    assert_eq!(shown, expected);
    assert_eq!(service.within(A_WHILE), [], "only one");

    service.click(shown.number, "from-the-compositor")?;
    desktop.until("the desktop lets the window come to the front")?;
    desktop.until("opened from a notification")?;
    desktop.until(&in_view(tasks::SHORELINE_DRIFT))
}

#[test]
fn cap_notifications__once_as_a_summary_until_all_of_it_was_opened() -> Result<(), Failure> {
    let home = Home::new("news-all")?;
    let bus = Bus::start(&home.data())?;
    let service = Notifications::start(&bus, PLAIN)?;
    // Two before there is a window, one after that.
    let mut desktop = start(&home, &bus, "0,0,1500", "0")?;
    let shown = service.next_shown()?;
    assert_eq!(shown.title, "2 new assignments and 1 mention");
    assert_eq!(shown.body, "Shoreline drift model\nWater-ingress test\nNavigation");
    desktop.palette("shoreline drift")?;
    desktop.until(&in_view(tasks::SHORELINE_DRIFT))?;
    desktop.palette("water-ingress")?;
    desktop.until(&in_view(tasks::WATER_INGRESS_TEST))?;
    assert_eq!(service.within(Duration::from_secs(1)), [], "one of them is still to be seen");
    desktop.palette("navigation")?;
    desktop.until(&in_view(tasks::NAVIGATION))?;
    assert_eq!(service.next()?, Asked::Close(shown.number));
    Ok(())
}

/// There are several tasks, so the window stays as it is.
#[test]
fn cap_notifications__once_as_a_summary_whose_click_raises_the_window() -> Result<(), Failure> {
    let home = Home::new("news-raise")?;
    let bus = Bus::start(&home.data())?;
    let service = Notifications::start(&bus, PLAIN)?;
    let mut desktop = start(&home, &bus, "300,0", "0")?;
    let shown = service.next_shown()?;
    assert_eq!(shown.title, "1 new assignment and 1 mention");
    service.click(shown.number, "from-the-compositor")?;
    desktop.until("the desktop lets the window come to the front")?;
    desktop.until("opened from a notification")
}

/// A click could not do anything any more.
#[test]
fn cap_notifications__once_and_taken_back_at_the_end() -> Result<(), Failure> {
    let home = Home::new("news-end")?;
    let bus = Bus::start(&home.data())?;
    let service = Notifications::start(&bus, PLAIN)?;
    let mut desktop = start(&home, &bus, "300", "0")?;
    let shown = service.next_shown()?;
    // Nothing is taken for markup if the service does not.
    assert_eq!(shown.body, "Shoreline drift model\n@Ravi Venn is drift < 2 m & falling?");
    desktop.terminate()?;
    assert_eq!(service.next()?, Asked::Close(shown.number));
    Ok(())
}

/// Without its number, which comes with the answer, it could not be taken back.
#[test]
fn cap_notifications__once_and_taken_back_before_the_desktop_has_answered() -> Result<(), Failure> {
    let home = Home::new("news-slow")?;
    let bus = Bus::start(&home.data())?;
    let service = Notifications::start_slow(&bus, PLAIN, Duration::from_millis(700))?;
    let mut desktop = start(&home, &bus, "300", "0")?;
    let shown = service.next_shown()?;
    desktop.terminate()?;
    assert_eq!(service.next()?, Asked::Close(shown.number));
    Ok(())
}

#[test]
fn cap_notifications__once_and_a_click_while_the_window_closes_opens_it_again()
-> Result<(), Failure> {
    let home = Home::new("news-late")?;
    let bus = Bus::start(&home.data())?;
    let service = Notifications::start(&bus, PLAIN)?;
    // Saving takes long enough to click before it is done.
    let mut desktop = start(&home, &bus, "300", "2000")?;
    let shown = service.next_shown()?;
    desktop.keys(&["-M", "ctrl", "-k", "q", "-m", "ctrl", "-s", "300"])?;
    service.click(shown.number, "from-the-compositor")?;
    desktop.until("everything is saved")?;
    desktop.until("opened from a notification")?;
    desktop.until(&in_view(tasks::SHORELINE_DRIFT))?;
    // The window comes with the task in it, instead of sliding it in.
    desktop.until("first frame")
}

/// The other thing that happens at the same time is told, so nothing has to be waited for.
#[test]
fn cap_notifications__once_and_not_for_the_task_in_view() -> Result<(), Failure> {
    let home = Home::new("news-seen")?;
    let bus = Bus::start(&home.data())?;
    let service = Notifications::start(&bus, PLAIN)?;
    let mut desktop = start(&home, &bus, "8000,0", "0")?;
    desktop.palette("shoreline drift")?;
    desktop.until(&in_view(tasks::SHORELINE_DRIFT))?;
    let shown = service.next_shown()?;
    assert_eq!(
        (shown.title.as_str(), shown.body.as_str()),
        ("Assigned to you", "Water-ingress test")
    );
    Ok(())
}

#[test]
fn cap_notifications__once_and_not_for_what_is_switched_off() -> Result<(), Failure> {
    let home = Home::new("news-off")?;
    let bus = Bus::start(&home.data())?;
    let service = Notifications::start(&bus, PLAIN)?;
    let mut desktop = start(&home, &bus, "10000,0", "0")?;
    let open = "-s 300 -M ctrl -k comma -m ctrl -s 800";
    // Past the first page to its tab, to the next one, and on that page to the second switch.
    let choose =
        "-k Tab -k Tab -k Tab -k Tab -k Tab -k Tab -k Right -k space -s 300 -k Tab -k Tab -k space";
    desktop.keys(&open.split(' ').chain(choose.split(' ')).collect::<Vec<_>>())?;
    desktop.until("assignments: true, mentions: false")?;
    let shown = service.next_shown()?;
    assert_eq!(
        (shown.title.as_str(), shown.body.as_str()),
        ("Assigned to you", "Water-ingress test")
    );
    Ok(())
}

/// Its service takes plain text, whatever the other one says that it has as well.
#[test]
fn cap_notifications__once_on_gnome() -> Result<(), Failure> {
    let home = Home::new("news-gnome")?;
    let bus = Bus::start(&home.data())?;
    let service = Notifications::start(&bus, MARKUP)?;
    let gnome = GnomeShell::start(&bus)?;
    let _desktop = start(&home, &bus, "300", "0")?;
    let (program, parts) = gnome.next()?;
    assert_eq!(program, ID);
    let text = |name: &str| parts.get(name).and_then(glib::Variant::get::<String>);
    let body = "Shoreline drift model\n@Ravi Venn is drift < 2 m & falling?";
    assert_eq!(text("body").as_deref(), Some(body));
    assert_eq!(text("default-action").as_deref(), Some("app.show-task"));
    let target = parts.get("default-action-target").and_then(glib::Variant::get::<i64>);
    assert_eq!(target, Some(tasks::SHORELINE_DRIFT.0));
    assert!(parts.get("icon").is_some_and(|icon| icon.to_string().contains(ID)));
    assert_eq!(service.within(Duration::ZERO), [], "not twice");
    Ok(())
}
