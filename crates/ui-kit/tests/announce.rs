//! What is said to a screen reader, on desktops with and without a bus for assistive technology.
//!
//! GTK crashes on its own `announce` without that bus, which other tests hide: they set
//! `GTK_A11Y=none`. These run the way a desktop without it would.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a helper that fails is a failed test"
)]
#![expect(clippy::print_stdout, reason = "the outer process reads that the test passed")]

use std::cell::RefCell;
use std::fs::File;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gio, glib};

const INSIDE: &str = "UI_KIT_TEST_INSIDE";
const PASSED: &str = "passed on the desktop";

/// What the desktop of a test has.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Desktop {
    /// Neither a session bus nor one for assistive technology.
    NoBus,
    /// A session bus that knows nothing about assistive technology.
    OnlySessionBus,
    ScreenReaders,
}

/// Runs the test in a compositor: this process starts itself again there, for that test alone.
fn on(desktop: Desktop, name: &str, a11y: Option<&str>, test: impl FnOnce()) {
    if std::env::var_os(INSIDE).is_some() {
        adw::init().expect("a display");
        ui_kit::init();
        test();
        println!("{PASSED}");
        return;
    }
    let home = std::env::temp_dir().join(format!("say-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut command = Command::new("timeout");
    command.arg("60");
    match desktop {
        Desktop::NoBus => {
            command.env("DBUS_SESSION_BUS_ADDRESS", "disabled:");
        }
        Desktop::OnlySessionBus => {
            // Without folders for services, nothing can start the other bus.
            let config = home.join("bus.conf");
            let text = "<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen>\
                <policy context=\"default\"><allow send_destination=\"*\"/><allow own=\"*\"/>\
                <allow eavesdrop=\"false\"/></policy></busconfig>";
            std::fs::write(&config, text).unwrap();
            command.args(["dbus-run-session", "--config-file"]).arg(config).arg("--");
        }
        Desktop::ScreenReaders => {
            command.args(["dbus-run-session", "--"]);
        }
    }
    command
        .args(["cage", "--"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(INSIDE, "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env_remove("AT_SPI_BUS_ADDRESS")
        .env_remove("GTK_A11Y")
        .env("XDG_RUNTIME_DIR", &home)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("GDK_BACKEND", "wayland")
        .env("GDK_DEBUG", "no-portals")
        .env("GSETTINGS_BACKEND", "memory")
        .env("GSK_RENDERER", "cairo");
    if let Some(a11y) = a11y {
        command.env("GTK_A11Y", a11y);
    }
    // Files and not pipes: the bus for screen readers sometimes outlives the rest, and a pipe only
    // ends when everybody who has it is gone.
    let (said, wrong) = (home.join("said"), home.join("wrong"));
    command.stdout(File::create(&said).unwrap()).stderr(File::create(&wrong).unwrap());
    command.status().expect("run this with ./dev/run, which has the compositor");
    let read = |file| String::from_utf8_lossy(&std::fs::read(file).unwrap()).into_owned();
    let (said, wrong) = (read(said), read(wrong));
    // One that outlives the rest may still write there, so this can fail.
    let _ = std::fs::remove_dir_all(&home);
    assert!(said.contains(PASSED), "{name} did not get to its end:\n{said}\n{wrong}");
}

/// Lets GTK work until this is true.
fn until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    // Wakes the loop, so that it looks again and notices the deadline.
    let tick = glib::timeout_add_local(Duration::from_millis(5), || glib::ControlFlow::Continue);
    while !done() {
        assert!(Instant::now() < deadline, "waited too long: {what}");
        glib::MainContext::default().iteration(true);
    }
    tick.remove();
}

/// A window with a widget that has the focus, and a label that never had it.
fn window() -> (gtk::Window, gtk::Label, gtk::Label) {
    let focused = gtk::Label::builder().label("Chart").selectable(true).build();
    let label = gtk::Label::new(Some("Wrong date"));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    content.append(&focused);
    content.append(&label);
    let window = gtk::Window::builder().child(&content).build();
    window.present();
    until("the window is shown", || label.is_mapped());
    assert!(focused.grab_focus());
    (window, focused, label)
}

fn say_everything() {
    let (window, focused, label) = window();
    ui_kit::announce(&focused, "from the focus");
    ui_kit::announce(&label, "from the label");
    ui_kit::announce(&window, "from the window");
    ui_kit::announce(&gtk::Label::new(None), "from a widget that is not shown");
    window.destroy();
    ui_kit::announce(&window, "from a window that is gone");
}

#[test]
fn nothing_breaks_without_a_bus() {
    on(Desktop::NoBus, "nothing_breaks_without_a_bus", None, say_everything);
}

#[test]
fn nothing_breaks_without_assistive_technology() {
    let name = "nothing_breaks_without_assistive_technology";
    on(Desktop::OnlySessionBus, name, None, say_everything);
}

#[test]
fn nothing_breaks_if_it_is_turned_off() {
    on(Desktop::NoBus, "nothing_breaks_if_it_is_turned_off", Some("none"), say_everything);
}

#[test]
fn a_screen_reader_gets_every_announcement() {
    on(Desktop::ScreenReaders, "a_screen_reader_gets_every_announcement", None, || {
        let heard = listen();
        let (_window, focused, label) = window();
        ui_kit::announce(&focused, "from the focus");
        ui_kit::announce(&label, "from the label");
        until("both were heard", || heard.borrow().len() >= 2);
        assert_eq!(*heard.borrow(), ["from the focus", "from the label"]);
    });
}

/// Hears what a screen reader would hear.
fn listen() -> Rc<RefCell<Vec<String>>> {
    let session = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).unwrap();
    let address = session
        .call_sync(
            Some("org.a11y.Bus"),
            "/org/a11y/bus",
            "org.a11y.Bus",
            "GetAddress",
            None,
            None,
            gio::DBusCallFlags::NONE,
            20_000,
            gio::Cancellable::NONE,
        )
        .unwrap();
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
        | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    let bus = gio::DBusConnection::for_address_sync(
        &address.child_value(0).get::<String>().unwrap(),
        flags,
        None,
        gio::Cancellable::NONE,
    )
    .unwrap();
    let heard = Rc::<RefCell<Vec<String>>>::default();
    let subscription = bus.subscribe_to_signal(
        None,
        Some("org.a11y.atspi.Event.Object"),
        Some("Announcement"),
        None,
        None,
        gio::DBusSignalFlags::NONE,
        {
            let heard = heard.clone();
            move |signal| {
                let text = signal.parameters.child_value(3).as_variant();
                heard.borrow_mut().push(text.and_then(|text| text.get()).unwrap_or_default());
            }
        },
    );
    // It listens until the process ends.
    std::mem::forget(subscription);
    heard
}
