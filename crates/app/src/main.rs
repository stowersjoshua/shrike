//! Starts the application.

use std::io::Write;
use std::time::Instant;

use gtk::glib;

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
    app::run(demo, started)
}

fn say(text: &str) -> glib::ExitCode {
    match std::io::stdout().write_all(text.as_bytes()) {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(_) => glib::ExitCode::FAILURE,
    }
}
