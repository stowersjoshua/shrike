//! Starts the application.

use std::io::Write;
use std::time::Instant;

use gtk::glib;

const HELP: &str = "\
Shrike, an unofficial client for Wrike

Usage: shrike [--demo]
       shrike mcp [--demo]

  --demo      Show invented data instead of your own. Nothing is sent or saved.
  --version   Print the version
  --help      Print this text

Agents such as Claude Code start `shrike mcp` by themselves. It lets them work with
your tasks while Shrike is open. Add an agent in the preferences first, and use the
command that is shown there.

RUST_LOG=app=debug prints how long starting takes.
";

fn main() -> glib::ExitCode {
    let started = Instant::now();
    let mut demo = false;
    let mut is_for_agents = false;
    for (at, argument) in std::env::args().skip(1).enumerate() {
        match argument.as_str() {
            "mcp" if at == 0 => is_for_agents = true,
            "--demo" => demo = true,
            "--version" => return say(concat!("shrike ", env!("CARGO_PKG_VERSION"), "\n")),
            "--help" | "-h" => return say(HELP),
            other => {
                complain(&format!("unknown option {other}\n\n{HELP}"));
                return glib::ExitCode::from(2);
            }
        }
    }
    if is_for_agents {
        return match app::talk_to_agent(demo) {
            Ok(()) => glib::ExitCode::SUCCESS,
            Err(error) => {
                complain(&format!("the agent cannot be reached any more: {error}\n"));
                glib::ExitCode::FAILURE
            }
        };
    }
    app::run(demo, started)
}

fn complain(text: &str) {
    // Nothing else can be done if the terminal is gone.
    let _written = std::io::stderr().write_all(text.as_bytes());
}

fn say(text: &str) -> glib::ExitCode {
    match std::io::stdout().write_all(text.as_bytes()) {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(_) => glib::ExitCode::FAILURE,
    }
}
