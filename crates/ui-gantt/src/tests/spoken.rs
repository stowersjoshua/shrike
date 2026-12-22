//! What a screen reader finds. The test asks the way one does: over the bus for assistive
//! technology, where GTK answers for the chart.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use demo::known::tasks;
use gtk::gdk::{Key, ModifierType};
use gtk::{gio, glib};
use timeline::Scale;

use super::stage::{Stage, on_stage_with_readers};

const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
/// Bits of the states of an object.
const EXPANDED: u32 = 10;
const EXPANDABLE: u32 = 9;
const FOCUSED: u32 = 12;
const SELECTED: u32 = 23;

/// Something on the bus: who answers for it, and its path there.
type Address = (String, String);

/// A state that changed, as (path, state, on).
type Heard = Rc<RefCell<Vec<(String, String, bool)>>>;

struct Reader {
    bus: gio::DBusConnection,
    heard: Heard,
    _listens: gio::SignalSubscription,
}

/// Runs the main loop until a future is done, because the chart answers in the same thread.
fn wait<T: 'static>(future: impl Future<Output = T> + 'static) -> T {
    let context = glib::MainContext::default();
    let done = Rc::new(RefCell::new(None));
    let result = done.clone();
    context.spawn_local(async move {
        let value = future.await;
        result.replace(Some(value));
    });
    let start = Instant::now();
    loop {
        if let Some(value) = done.take() {
            return value;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "no answer from the bus");
        context.iteration(true);
    }
}

fn call(
    bus: &gio::DBusConnection,
    (name, path): &Address,
    interface: &str,
    method: &str,
    arguments: Option<glib::Variant>,
) -> glib::Variant {
    let (bus, name, path) = (bus.clone(), name.clone(), path.clone());
    let (interface, method) = (interface.to_owned(), method.to_owned());
    wait(async move {
        let flags = gio::DBusCallFlags::NONE;
        let answer = bus.call_future(
            Some(&name),
            &path,
            &interface,
            &method,
            arguments.as_ref(),
            None,
            flags,
            10_000,
        );
        answer.await.unwrap_or_else(|error| panic!("{method} of {path}: {error}"))
    })
}

impl Reader {
    fn new() -> Self {
        let session = wait(gio::bus_get_future(gio::BusType::Session)).unwrap();
        let launcher = ("org.a11y.Bus".to_owned(), "/org/a11y/bus".to_owned());
        let address = call(&session, &launcher, "org.a11y.Bus", "GetAddress", None);
        let address: (String,) = address.get().unwrap();
        let bus = wait(gio::DBusConnection::for_address_future(
            &address.0,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
        ))
        .unwrap();
        let heard = Heard::default();
        let sink = heard.clone();
        let listens = bus.subscribe_to_signal(
            None,
            Some("org.a11y.atspi.Event.Object"),
            Some("StateChanged"),
            None,
            None,
            gio::DBusSignalFlags::NONE,
            move |signal| {
                let state: String = signal.parameters.child_value(0).get().unwrap();
                let on: i32 = signal.parameters.child_value(1).get().unwrap();
                sink.borrow_mut().push((signal.object_path.to_owned(), state, on != 0));
            },
        );
        let registry =
            ("org.a11y.atspi.Registry".to_owned(), "/org/a11y/atspi/registry".to_owned());
        // GTK stays silent until somebody listens.
        let events = ("object:state-changed", Vec::<String>::new(), "").to_variant();
        call(&bus, &registry, "org.a11y.atspi.Registry", "RegisterEvent", Some(events));
        Self { bus, heard, _listens: listens }
    }

    fn ask(&self, of: &Address, method: &str) -> glib::Variant {
        call(&self.bus, of, ACCESSIBLE, method, None).child_value(0)
    }

    fn property(&self, of: &Address, name: &str) -> glib::Variant {
        let arguments = (ACCESSIBLE, name).to_variant();
        let answer = call(&self.bus, of, "org.freedesktop.DBus.Properties", "Get", Some(arguments));
        answer.child_value(0).as_variant().unwrap()
    }

    fn children(&self, of: &Address) -> Vec<Address> {
        let children = self.ask(of, "GetChildren");
        children
            .iter()
            .map(|child| {
                let name = child.child_value(0).get().unwrap();
                (name, child.child_value(1).str().unwrap().to_owned())
            })
            .collect()
    }

    fn text(&self, of: &Address, property: &str) -> String {
        self.property(of, property).get().unwrap()
    }

    fn role(&self, of: &Address) -> String {
        self.ask(of, "GetRoleName").get().unwrap()
    }

    fn has(&self, of: &Address, state: u32) -> bool {
        let states: Vec<u32> = self.ask(of, "GetState").get().unwrap();
        states[(state / 32) as usize] & (1 << (state % 32)) != 0
    }

    fn attributes(&self, of: &Address) -> HashMap<String, String> {
        self.ask(of, "GetAttributes").get().unwrap()
    }

    /// Everything below, until one is called this.
    fn find(&self, name: &str) -> Address {
        let desktop = ("org.a11y.atspi.Registry".to_owned(), ROOT.to_owned());
        let mut open = self.children(&desktop);
        while let Some(at) = open.pop() {
            if self.text(&at, "Name") == name {
                return at;
            }
            open.extend(self.children(&at));
        }
        panic!("nothing is called {name}");
    }

    /// The chart, and the list of rows in it.
    fn chart(&self) -> (Address, Address) {
        let chart = self.find("Gantt chart");
        let list = self.children(&chart).swap_remove(0);
        assert_eq!(self.role(&list), "tree");
        (chart, list)
    }

    fn row(&self, rows: &[Address], start: &str) -> Address {
        let found = rows.iter().find(|row| self.text(row, "Name").starts_with(start));
        found.unwrap_or_else(|| panic!("no row begins with {start}")).clone()
    }
}

/// A keyboard that nobody presses. Without one the compositor gives the focus to no window.
pub struct Keyboard(std::process::Child);

impl Keyboard {
    pub fn plug_in(stage: &Stage) -> Self {
        let sleep = std::process::Command::new("wtype").args(["-s", "60000"]).spawn();
        let this = Self(sleep.expect("wtype is part of the image"));
        stage.gantt.canvas.grab_focus();
        stage.until("the chart has the focus", |s| s.gantt.canvas.has_focus());
        this
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        let _gone = self.0.kill();
        let _status = self.0.wait();
    }
}

#[test]
fn a_screen_reader_can_walk_through_the_rows() {
    on_stage_with_readers(|| {
        let stage = Stage::new();
        let reader = Reader::new();
        stage.gantt.context.selection.select_only(tasks::SONAR_DRIVER);
        stage.rest();
        let (_, list) = reader.chart();
        let rows = reader.children(&list);
        let shown = stage.gantt.chart.borrow().scene().rows.clone();
        assert_eq!(rows.len(), shown.len());
        assert!(rows.iter().all(|row| reader.role(row) == "tree item"));

        let sonar = reader.row(&rows, "Sonar driver port, January 7 to");
        assert!(reader.has(&sonar, SELECTED));
        assert_eq!(reader.attributes(&sonar)["level"], "2");
        assert!(reader.text(&sonar, "Description").contains("Followed by"));
        let parent = reader.row(&rows, "Navigation");
        assert!(reader.has(&parent, EXPANDABLE) && reader.has(&parent, EXPANDED));
        assert!(!reader.has(&parent, SELECTED));
        assert_eq!(reader.attributes(&parent)["level"], "1");

        // Every row knows its way back, and where it is.
        for (at, row) in rows.iter().enumerate() {
            let index: i32 = reader.ask(row, "GetIndexInParent").get().unwrap();
            assert_eq!(index as usize, at);
            assert_eq!(reader.property(row, "Parent").child_value(1).str(), Some(&*list.1));
        }

        // Folding takes the rows below away.
        let _keyboard = Keyboard::plug_in(&stage);
        let at = stage.gantt.chart.borrow().rows.rows_of(tasks::NAVIGATION).next().unwrap();
        stage.gantt.select_row(at, ModifierType::empty());
        assert!(stage.key(Key::Left, ModifierType::empty()));
        stage.rest();
        assert!(!reader.has(&parent, EXPANDED), "it is still the same object");
        assert!(reader.children(&list).len() < rows.len());
    });
}

#[test]
fn a_screen_reader_follows_the_cursor() {
    on_stage_with_readers(|| {
        let stage = Stage::new();
        let reader = Reader::new();
        let _keyboard = Keyboard::plug_in(&stage);
        stage.gantt.context.selection.select_only(tasks::NAVIGATION);
        stage.rest();
        stage.wait(300);
        let (chart, list) = reader.chart();
        reader.heard.borrow_mut().clear();
        assert!(stage.key(Key::Down, ModifierType::empty()));
        stage.rest();
        let rows = reader.children(&list);
        let sonar = reader.row(&rows, "Sonar driver port");
        assert!(reader.has(&sonar, FOCUSED));
        assert!(!reader.has(&chart, FOCUSED), "the row has it instead");
        let focused: Vec<_> = {
            let heard = reader.heard.borrow();
            heard.iter().filter(|(_, state, _)| state == "focused").cloned().collect()
        };
        let before = reader.row(&rows, "Navigation");
        assert_eq!(
            focused,
            [
                (before.1.clone(), "focused".to_owned(), false),
                (sonar.1.clone(), "focused".to_owned(), true),
            ]
        );

        // Closing a row is heard from the row itself.
        assert!(stage.key(Key::Up, ModifierType::empty()));
        reader.heard.borrow_mut().clear();
        assert!(stage.key(Key::Left, ModifierType::empty()));
        stage.rest();
        let closed = (before.1, "expanded".to_owned(), false);
        assert!(reader.heard.borrow().contains(&closed), "{:?}", reader.heard.borrow());
    });
}

#[test]
fn cap_gantt_view__out_of_view_a_screen_reader_hears_where_the_bar_is() {
    on_stage_with_readers(|| {
        let stage = Stage::new();
        let reader = Reader::new();
        let (_, list) = reader.chart();
        let says = || {
            let row = reader.row(&reader.children(&list), "Shoreline drift model");
            reader.text(&row, "Description")
        };
        let near = says();
        assert!(near.contains("Followed by"), "{near}");
        let gantt = &stage.gantt;
        let here = gantt.chart.borrow().scale;
        for (days, side) in [(400.0, "Before"), (-400.0, "After")] {
            let there = Scale::new(here.pixels_per_day(), here.day_at(0.0) + days, 0.0);
            gantt.place(Some(there));
            stage.rest();
            assert_eq!(says(), format!("{side} the dates on screen, press G to go there. {near}"));
        }
        gantt.place(Some(here));
        stage.rest();
        assert_eq!(says(), near);
    });
}
