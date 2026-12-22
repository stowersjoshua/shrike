//! Starts the application.

use std::cell::RefCell;
use std::io::Write;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use adw::prelude::*;
use app::{APP_ID, Options, Window};
use demo::DemoBackend;
use gtk::{gio, glib};
use tracing_subscriber::EnvFilter;
use ui_kit::Clock;

const HELP: &str = "\
Wrike Client, an unofficial client for Wrike

Usage: wrike-client [--demo]

  --demo      Show invented data instead of your own. Nothing is sent or saved.
  --version   Print the version
  --help      Print this text

RUST_LOG=app=debug prints how long starting takes.
";

fn main() -> glib::ExitCode {
    let started = Instant::now();
    let mut demo = false;
    for argument in std::env::args().skip(1) {
        match argument.as_str() {
            "--demo" => demo = true,
            "--version" => return say(concat!("wrike-client ", env!("CARGO_PKG_VERSION"), "\n")),
            "--help" | "-h" => return say(HELP),
            other => {
                // Nothing else can be done if the terminal is gone.
                let _written = write!(std::io::stderr(), "unknown option {other}\n\n{HELP}");
                return glib::ExitCode::from(2);
            }
        }
    }
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();

    // The demo runs next to the real thing instead of raising its window.
    let flags =
        if demo { gio::ApplicationFlags::NON_UNIQUE } else { gio::ApplicationFlags::default() };
    let application = adw::Application::builder().application_id(APP_ID).flags(flags).build();
    glib::set_application_name("Wrike Client");
    application.connect_startup(move |_| {
        app::init();
        gtk::Window::set_default_icon_name(APP_ID);
        tracing::debug!(ms = started.elapsed().as_millis(), "startup: toolkit ready");
    });
    let open: Rc<RefCell<Option<Window>>> = Rc::default();
    application.connect_activate(move |application| {
        if let Some(window) = open.borrow().as_ref() {
            window.window().present();
            return;
        }
        if !demo {
            not_connected(application);
            return;
        }
        let (application, open) = (application.clone(), open.clone());
        // The application would quit before the window exists.
        let hold = application.hold();
        glib::spawn_future_local(async move {
            let options = Options {
                backend: Arc::new(DemoBackend::interactive()),
                clock: Clock::system(),
                theme: Some(ui_kit::theme_path()),
                preferences: None,
            };
            let window = app::open(&application, options).await;
            report_first_frame(window.window(), started);
            window.window().present();
            window.window().connect_destroy({
                let open = open.clone();
                move |_| drop(open.take())
            });
            open.replace(Some(window));
            drop(hold);
        });
    });
    application.run_with_args::<&str>(&[])
}

fn say(text: &str) -> glib::ExitCode {
    match std::io::stdout().write_all(text.as_bytes()) {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(_) => glib::ExitCode::FAILURE,
    }
}

/// Until `runtime` provides the real backend.
fn not_connected(application: &adw::Application) {
    let page = ui_kit::empty_state(
        "network-offline-symbolic",
        "Not connected to Wrike yet",
        "This version cannot sign in. Start it with --demo to look around with invented data.",
    );
    let content = adw::ToolbarView::builder().content(&page).build();
    content.add_top_bar(&adw::HeaderBar::new());
    let window = adw::ApplicationWindow::builder()
        .application(application)
        .title("Wrike Client")
        .content(&content)
        .default_width(560)
        .default_height(420)
        .build();
    window.present();
}

fn report_first_frame(window: &adw::ApplicationWindow, started: Instant) {
    window.connect_realize(move |window| {
        let Some(clock) = window.frame_clock() else { return };
        let handler = Rc::new(RefCell::new(None));
        let id = clock.connect_after_paint({
            let handler = handler.clone();
            move |clock| {
                if let Some(id) = handler.take() {
                    tracing::debug!(ms = started.elapsed().as_millis(), "startup: first frame");
                    clock.disconnect(id);
                }
            }
        });
        handler.replace(Some(id));
    });
}
