//! A message bus of our own with a stand-in for what shows notifications. It has its own address
//! and starts no other services, so it can never reach the desktop of whoever runs the tests.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gio, glib};

use crate::desktop::Failure;

const CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:dir=DIR</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#;

const NAME: &str = "org.freedesktop.Notifications";
const PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = r#"<node><interface name="org.freedesktop.Notifications">
  <method name="GetCapabilities"><arg type="as" direction="out"/></method>
  <method name="Notify">
    <arg type="s" direction="in"/><arg type="u" direction="in"/><arg type="s" direction="in"/>
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="as" direction="in"/>
    <arg type="a{sv}" direction="in"/><arg type="i" direction="in"/>
    <arg type="u" direction="out"/>
  </method>
  <method name="CloseNotification"><arg type="u" direction="in"/></method>
</interface></node>"#;
const GNOME_NAME: &str = "org.gtk.Notifications";
const GNOME_PATH: &str = "/org/gtk/Notifications";
const GNOME_INTERFACE: &str = r#"<node><interface name="org.gtk.Notifications">
  <method name="AddNotification">
    <arg type="s" direction="in"/><arg type="s" direction="in"/><arg type="a{sv}" direction="in"/>
  </method>
  <method name="RemoveNotification">
    <arg type="s" direction="in"/><arg type="s" direction="in"/>
  </method>
</interface></node>"#;

/// Longer than the program waits for more news.
const PATIENCE: Duration = Duration::from_secs(20);

pub struct Bus {
    daemon: Child,
    pub address: String,
}

impl Bus {
    pub fn start(dir: &Path) -> Result<Self, Failure> {
        std::fs::create_dir_all(dir)?;
        let config = dir.join("bus.conf");
        std::fs::write(&config, CONFIG.replace("DIR", &dir.to_string_lossy()))?;
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()?;
        let mut address = String::new();
        let stdout = daemon.stdout.take().ok_or("no output")?;
        BufReader::new(stdout).read_line(&mut address)?;
        Ok(Self { daemon, address: address.trim().to_owned() })
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        let _gone = (self.daemon.kill(), self.daemon.wait());
    }
}

/// Answers calls on a thread of its own as long as the test runs.
fn serve(
    bus: &Bus,
    (name, path, interface): (&'static str, &'static str, &'static str),
    mut answer: impl FnMut(&str, &glib::Variant) -> Option<glib::Variant> + Send + 'static,
) -> Result<(gio::DBusConnection, glib::MainContext), Failure> {
    let (address, (sender, receiver)) = (bus.address.clone(), channel());
    std::thread::spawn(move || {
        let context = glib::MainContext::new();
        let served = context.with_thread_default(|| {
            let connection = connect(&address)?;
            let node = gio::DBusNodeInfo::for_xml(interface)?;
            let interface = node.lookup_interface(name).ok_or("no such interface")?;
            let answer = std::cell::RefCell::new(move |method: &str, given: &glib::Variant| {
                answer(method, given)
            });
            connection
                .register_object(path, &interface)
                .method_call(move |_, _, _, _, method, given, call| {
                    let answer = (answer.borrow_mut())(method, &given);
                    call.return_value(answer.as_ref());
                })
                .build()?;
            own(&connection, name)?;
            sender.send(Ok((connection, context.clone())))?;
            glib::MainLoop::new(Some(&context), false).run();
            Ok::<_, Failure>(())
        });
        if let Ok(Err(error)) = served {
            let _heard = sender.send(Err(format!("{name} did not start: {error}")));
        }
    });
    Ok(receiver.recv()??)
}

fn connect(address: &str) -> Result<gio::DBusConnection, glib::Error> {
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
        | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    gio::DBusConnection::for_address_sync(address, flags, None, gio::Cancellable::NONE)
}

fn own(connection: &gio::DBusConnection, name: &str) -> Result<(), glib::Error> {
    let bus = "org.freedesktop.DBus";
    let given = (name, 0_u32).to_variant();
    let flags = gio::DBusCallFlags::NONE;
    let path = "/org/freedesktop/DBus";
    let none = gio::Cancellable::NONE;
    connection
        .call_sync(Some(bus), path, bus, "RequestName", Some(&given), None, flags, -1, none)
        .map(drop)
}

/// What a program asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Asked {
    Show(Shown),
    /// Take the notification with this number away.
    Close(u32),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Shown {
    pub number: u32,
    pub replaces: u32,
    pub program: String,
    pub icon: Option<String>,
    pub desktop_file: Option<String>,
    pub title: String,
    pub body: String,
}

/// Like mako and most others.
pub struct Notifications {
    connection: gio::DBusConnection,
    /// Of the thread that answers.
    context: glib::MainContext,
    asked: Receiver<Asked>,
}

/// The hints of a notification, or what GNOME gets of it.
pub type Parts = HashMap<String, glib::Variant>;
type Given = (String, u32, String, String, String, Vec<String>, Parts, i32);

impl Notifications {
    pub fn start(bus: &Bus, abilities: &'static [&'static str]) -> Result<Self, Failure> {
        Self::start_slow(bus, abilities, Duration::ZERO)
    }

    /// It needs this long to answer that a notification is there.
    pub fn start_slow(
        bus: &Bus,
        abilities: &'static [&'static str],
        pause: Duration,
    ) -> Result<Self, Failure> {
        let (sender, asked) = channel();
        let mut last = 0_u32;
        let service = (NAME, PATH, INTERFACE);
        let (connection, context) = serve(bus, service, move |method, given| match method {
            "GetCapabilities" => Some((abilities,).to_variant()),
            "Notify" => {
                last += 1;
                let (program, replaces, _, title, body, _, hints, _) = given.get::<Given>()?;
                let hint = |name: &str| hints.get(name).and_then(glib::Variant::get::<String>);
                let (icon, desktop_file) = (hint("image-path"), hint("desktop-entry"));
                let shown =
                    Shown { number: last, replaces, program, icon, desktop_file, title, body };
                let _heard = sender.send(Asked::Show(shown));
                std::thread::park_timeout(pause);
                Some((last,).to_variant())
            }
            _ => {
                let _heard = sender.send(Asked::Close(given.get::<(u32,)>()?.0));
                None
            }
        })?;
        Ok(Self { connection, context, asked })
    }

    pub fn next(&self) -> Result<Asked, Failure> {
        self.asked.recv_timeout(PATIENCE).map_err(|_| "nothing was asked for".into())
    }

    pub fn next_shown(&self) -> Result<Shown, Failure> {
        match self.next()? {
            Asked::Show(shown) => Ok(shown),
            other => Err(format!("{other:?} instead of a notification").into()),
        }
    }

    /// Everything that is asked for in the next moment.
    pub fn within(&self, time: Duration) -> Vec<Asked> {
        self.asked.recv_timeout(time).into_iter().chain(self.asked.try_iter()).collect()
    }

    /// The user clicks on a notification, as mako and others tell it.
    pub fn click(&self, number: u32, token: &str) -> Result<(), Failure> {
        let (connection, token) = (self.connection.clone(), token.to_owned());
        let (sender, done) = channel();
        // On that thread the answer with the number is out by now. Before that, the program could
        // not know which notification this is.
        self.context.invoke(move || {
            let signals = [("ActivationToken", token.as_str()), ("ActionInvoked", "default")];
            let sent = signals.into_iter().try_for_each(|(signal, given)| {
                let given = (number, given).to_variant();
                connection.emit_signal(None, PATH, NAME, signal, Some(&given))
            });
            let _heard = sender.send(sent);
        });
        Ok(done.recv()??)
    }
}

/// GNOME Shell, whose own service GLib prefers.
pub struct GnomeShell {
    _connection: gio::DBusConnection,
    shown: Receiver<(String, Parts)>,
}

impl GnomeShell {
    pub fn start(bus: &Bus) -> Result<Self, Failure> {
        let (sender, shown) = channel();
        let service = (GNOME_NAME, GNOME_PATH, GNOME_INTERFACE);
        let (connection, _) = serve(bus, service, move |method, given| {
            if method == "AddNotification" {
                let (program, _, parts) = given.get::<(String, String, Parts)>()?;
                let _heard = sender.send((program, parts));
            }
            None
        })?;
        Ok(Self { _connection: connection, shown })
    }

    /// The program and the parts of the next notification.
    pub fn next(&self) -> Result<(String, Parts), Failure> {
        Ok(self.shown.recv_timeout(PATIENCE)?)
    }
}
