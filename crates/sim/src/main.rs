//! Serves an invented Wrike account on this machine.

use std::io::{self, Write};
use std::process::ExitCode;
use std::str::FromStr;
use std::time::Duration;

use jiff::Timestamp;
use sim::http::{Options, Server};
use sim::{Rates, Sim, World, WorldSpec};

const HELP: &str = "\
Serves an invented Wrike account at http://127.0.0.1:PORT

  --port PORT        where to listen (8765; 0 for any free port)
  --size TASKS       how many tasks to invent (2000)
  --seed SEED        another number gives another account (1)
  --small            a few hand-written tasks instead, with fixed dates in March 2026
  --token TOKEN      the bearer token to accept (sim-token)
  --latency-ms MS    how long every answer takes (0)
  --faults SHARE     the share of requests that go wrong, from 0 to 1 (0)
";

struct Settings {
    options: Options,
    size: usize,
    seed: u64,
    small: bool,
    faults: f64,
}

/// `None` if help was asked for.
fn settings(mut words: impl Iterator<Item = String>) -> Result<Option<Settings>, String> {
    fn value<T: FromStr>(name: &str, word: Option<String>) -> Result<T, String> {
        let word = word.ok_or_else(|| format!("{name} needs a value"))?;
        word.parse().map_err(|_| format!("{name} cannot be {word}"))
    }
    let mut settings = Settings {
        options: Options { port: 8765, ..Default::default() },
        size: 2000,
        seed: 1,
        small: false,
        faults: 0.0,
    };
    while let Some(name) = words.next() {
        match name.as_str() {
            "--port" => settings.options.port = value(&name, words.next())?,
            "--size" => settings.size = value(&name, words.next())?,
            "--seed" => settings.seed = value(&name, words.next())?,
            "--small" => settings.small = true,
            "--token" => settings.options.token = value(&name, words.next())?,
            "--latency-ms" => {
                settings.options.latency = Duration::from_millis(value(&name, words.next())?);
            }
            "--faults" => settings.faults = value(&name, words.next())?,
            "--help" | "-h" => return Ok(None),
            _ => return Err(format!("{name} is not known, see --help")),
        }
    }
    if !(0.0..=1.0).contains(&settings.faults) {
        return Err("--faults must be between 0 and 1".into());
    }
    Ok(Some(settings))
}

#[expect(clippy::disallowed_methods, reason = "the invented account should surround today")]
fn run(settings: Settings) -> io::Result<()> {
    let Settings { options, size, seed, small, faults } = settings;
    let world = if small {
        World::small().0
    } else {
        World::generate(&WorldSpec {
            seed,
            tasks: size,
            start: Timestamp::now(),
            is_scattered: true,
        })
    };
    let count = world.tasks().len();
    let mut sim = Sim::new(world, seed);
    sim.faults().rates(Rates::evenly(faults));
    let token = options.token.clone();
    let server = Server::start(sim, options)?;
    let mut out = io::stdout().lock();
    writeln!(out, "{count} tasks at {} with the token {token}", server.url())?;
    out.flush()?;
    drop(out);
    server.wait();
    Ok(())
}

fn main() -> ExitCode {
    let result = match settings(std::env::args().skip(1)) {
        Ok(Some(settings)) => run(settings).map_err(|error| error.to_string()),
        Ok(None) => io::stdout().write_all(HELP.as_bytes()).map_err(|error| error.to_string()),
        Err(problem) => Err(problem),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            let _ = writeln!(io::stderr(), "sim: {problem}");
            ExitCode::FAILURE
        }
    }
}
