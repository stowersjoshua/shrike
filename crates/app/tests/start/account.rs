//! The real program with the real runtime, which talks to an invented Wrike on this computer.

#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use std::path::Path;
use std::time::{Duration, Instant};

use sim::http::{Options, Server};
use sim::{Rates, Sim, SmallWorld};

use crate::desktop::{Desktop, Failure, Home};

struct Wrike {
    server: Server,
    world: SmallWorld,
}

impl Wrike {
    fn start() -> Result<Self, Failure> {
        Self::with_token("sim-token", 0)
    }

    fn with_token(token: &str, port: u16) -> Result<Self, Failure> {
        let (sim, world) = Sim::small();
        let options = Options { port, token: token.to_owned(), ..Options::default() };
        Ok(Self { server: Server::start(sim, options)?, world })
    }

    fn has_task(sim: &Sim, title: &str) -> bool {
        sim.world().tasks().iter().any(|task| task.title.as_deref() == Some(title))
    }

    /// Waits until the invented server is in the wanted state.
    fn until(&self, what: &str, is_so: impl Fn(&Sim) -> bool) -> Result<(), Failure> {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !is_so(&self.server.sim()) {
            if Instant::now() > deadline {
                return Err(format!("Wrike never got {what}").into());
            }
            pause();
        }
        Ok(())
    }
}

#[expect(clippy::disallowed_methods, reason = "it waits for another process")]
fn pause() {
    std::thread::sleep(Duration::from_millis(50));
}

fn open(home: &Home, address: &str) -> Result<Desktop, Failure> {
    let mut desktop = Desktop::start(home, &[("WRIKE_CLIENT_SIM", address)], &[])?;
    desktop.until("first frame")?;
    Ok(desktop)
}

/// Whether any file below the directory has this in it. SQLite stores text as it is.
fn has_text(dir: &Path, text: &str) -> Result<bool, Failure> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let found = match path.is_dir() {
            true => has_text(&path, text)?,
            false => std::fs::read(&path)?.windows(text.len()).any(|part| part == text.as_bytes()),
        };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}

fn count(dir: &Path) -> usize {
    std::fs::read_dir(dir).map_or(0, Iterator::count)
}

#[test]
fn cap_sign_in__sign_out_and_bad_token_in_the_real_program() -> Result<(), Failure> {
    let (home, wrike) = (Home::new("out")?, Wrike::start()?);
    let data = home.data().join("wrike-client-sim");
    let mut desktop = open(&home, &wrike.server.url())?;
    assert!(has_text(&data, "Robin Vale")?, "the account is there");

    desktop.palette("sign out")?;
    // Nothing is lost, so the safe answer has the focus, and the other one is a Tab away.
    desktop.keys(&["-k", "Tab", "-k", "Return"])?;
    desktop.until("asking for a token")?;
    assert!(!has_text(&data, "Robin Vale")?, "nothing of the account is left");

    // The address of the simulator is there already, and the focus is in the field for the token.
    desktop.keys(&["-s", "500", "not-the-token", "-k", "Return"])?;
    desktop.until("a problem with signing in fields=[Token, Address]")?;
    // Another address is not even asked: with a simulator, nothing may reach the real Wrike.
    let to_address = ["-s", "300", "-M", "shift", "-k", "ISO_Left_Tab", "-m", "shift"];
    let all = ["-M", "ctrl", "-k", "a", "-m", "ctrl"];
    desktop.keys(&[&to_address[..], &all, &["www.wrike.com", "-k", "Return"]].concat())?;
    desktop.until("a problem with signing in fields=[Address]")?;
    let address = wrike.server.url();
    desktop.keys(&["-s", "300", &address, "-s", "100", "-k", "Return"])?;
    desktop.until("a problem with signing in fields=[Token, Address]")?;
    // The answer put the focus into the field that is wrong, with everything in it selected.
    desktop.keys(&["-s", "300", "sim-token", "-k", "Return"])?;
    desktop.until("a toast")?;
    assert!(has_text(&data, "Robin Vale")?);
    let asked = wrike.server.sim().requests();
    assert!(asked > 0, "it was the simulator that said no");
    let log = desktop.log();
    assert!(!log.contains("not-the-token") && !log.contains("sim-token"), "{log}");
    desktop.terminate()?;
    assert!(!has_text(&home.data(), "not-the-token")?);
    Ok(())
}

#[test]
fn cap_offline_edits__restart_keeps_what_was_only_typed() -> Result<(), Failure> {
    let (home, wrike) = (Home::new("typed")?, Wrike::start()?);
    let mut desktop = open(&home, &wrike.server.url())?;
    desktop.keys(&["-M", "ctrl", "-k", "n", "-m", "ctrl", "-s", "600"])?;
    // Drafts are saved after half a second without a key. This ends before that.
    desktop.keys(&["Half a thought", "-s", "200"])?;
    desktop.terminate()?;
    assert!(has_text(&home.data(), "Half a thought")?, "{}", desktop.log());

    // The same when the user closes the dialog and at once the window.
    let mut desktop = open(&home, &wrike.server.url())?;
    let new = ["-M", "ctrl", "-k", "n", "-m", "ctrl", "-s", "600", "Another idea"];
    let quit = ["-k", "Escape", "-s", "50", "-M", "ctrl", "-k", "q", "-m", "ctrl"];
    desktop.keys(&[&new[..], &quit[..]].concat())?;
    desktop.ends()?;
    assert!(has_text(&home.data(), "Another idea")?, "{}", desktop.log());
    Ok(())
}

/// Replaces the database of the only account by something else.
fn damage(data: &Path) -> Result<(), Failure> {
    let mut broken = 0;
    for account in std::fs::read_dir(data)? {
        let account = account?.path();
        if !account.join("account.json").exists() {
            continue;
        }
        for file in std::fs::read_dir(account)? {
            let file = file?.path();
            // Whatever is still in the log would repair the database.
            if file.to_string_lossy().ends_with("-wal") {
                std::fs::write(&file, "")?;
            }
            if std::fs::read(&file).is_ok_and(|bytes| bytes.starts_with(b"SQLite format 3")) {
                std::fs::write(&file, "This was a database. ".repeat(500))?;
                broken += 1;
            }
        }
    }
    assert_eq!(broken, 1);
    Ok(())
}

#[test]
fn unreadable_data_is_kept_and_the_program_starts_again() -> Result<(), Failure> {
    let (home, wrike) = (Home::new("broken")?, Wrike::start()?);
    let address = wrike.server.url();
    open(&home, &address)?.terminate()?;
    let data = home.data().join("wrike-client-sim");
    let aside = data.join("set-aside");
    // "Try again" has the focus. The ways out are below it, and ask once more. Signing out does so
    // with "Cancel" in focus.
    let start_again = ["-s", "500", "-k", "Tab", "-k", "Return", "-s", "500", "-k", "Return"];
    let sign_out = [
        &["-s", "500", "-k", "Tab", "-k", "Tab", "-k", "Return"][..],
        &["-s", "500", "-k", "Tab", "-k", "Return"],
    ]
    .concat();
    for (way_out, before) in [(&start_again[..], 0), (&sign_out, 1)] {
        damage(&data)?;
        let mut desktop = Desktop::start(&home, &[("WRIKE_CLIENT_SIM", &address)], &[])?;
        desktop.until("could not start")?;
        desktop.until("first frame")?;
        assert_eq!(count(&aside), before, "nothing happens without being asked for");
        desktop.keys(way_out)?;
        // The simulator signs in by itself.
        desktop.until("startup: data open")?;
        desktop.until("a toast")?;
        desktop.terminate()?;
        assert_eq!(count(&aside), before + 1);
        assert_eq!(count(&home.data()), 1, "it is where the runtime finds it again");
    }
    assert!(has_text(&aside, "This was a database.")?, "the copy has everything");
    Ok(())
}

#[test]
fn a_second_program_does_not_touch_the_data_of_the_first() -> Result<(), Failure> {
    let (home, wrike) = (Home::new("twice")?, Wrike::start()?);
    let address = wrike.server.url();
    let mut first = open(&home, &address)?;
    let mut second = Desktop::start(&home, &[("WRIKE_CLIENT_SIM", &address)], &[])?;
    second.until("another process has the data")?;
    first.terminate()?;
    // "Try again" works as soon as the first one is gone.
    second.keys_until(&["-k", "Return"], "startup: data open")?;
    second.terminate()
}

/// Creates a task with the dialog, in the folder that is open.
fn create_task(desktop: &mut Desktop, title: &str) -> Result<(), Failure> {
    let new = ["-M", "ctrl", "-k", "n", "-m", "ctrl", "-s", "600", title];
    desktop.keys(&[&new[..], &["-M", "ctrl", "-k", "Return", "-m", "ctrl"]].concat())?;
    desktop.until("a toast")
}

#[test]
#[ignore = "needs the sync engine, which is not on main yet"]
fn cap_offline_edits__restart_in_the_real_program() -> Result<(), Failure> {
    let (home, wrike) = (Home::new("sync")?, Wrike::start()?);
    let address = wrike.server.url();
    let port = wrike.server.address().port();
    let mut desktop = open(&home, &address)?;
    // The first sync, without anything being pressed.
    desktop.until("state=\"Synced")?;
    desktop.palette("restore the dinghy")?;
    create_task(&mut desktop, "Varnish the oars")?;
    wrike.until("the new task", |sim| Wrike::has_task(sim, "Varnish the oars"))?;

    // The network goes away, and the program is ended with an edit that nobody has got.
    drop(wrike);
    create_task(&mut desktop, "Mend the sail")?;
    desktop.terminate()?;
    let mut desktop = open(&home, &address)?;
    desktop.ever("1 edit waiting")?;
    let wrike = Wrike::with_token("sim-token", port)?;
    wrike.until("the edit from before", |sim| Wrike::has_task(sim, "Mend the sail"))?;
    let tasks = wrike.server.sim().world().tasks();
    let same = tasks.iter().filter(|task| task.title.as_deref() == Some("Mend the sail"));
    assert_eq!(same.count(), 1);
    desktop.terminate()
}

#[test]
#[ignore = "needs the sync engine, which is not on main yet"]
fn cap_sign_in__bad_token_is_replaced_and_edits_are_kept() -> Result<(), Failure> {
    let (home, wrike) = (Home::new("expired")?, Wrike::start()?);
    let port = wrike.server.address().port();
    let mut desktop = open(&home, &wrike.server.url())?;
    desktop.until("state=\"Synced")?;
    desktop.palette("restore the dinghy")?;
    drop(wrike);
    // The same account, where the old token was revoked.
    let wrike = Wrike::with_token("another-token", port)?;
    create_task(&mut desktop, "Mend the sail")?;
    desktop.ever("state=\"Sign in again\"")?;
    desktop.palette("new access token")?;
    desktop.keys(&["-s", "400", "another-token", "-k", "Return"])?;
    desktop.until("a toast")?;
    wrike.until("the edit from before", |sim| Wrike::has_task(sim, "Mend the sail"))?;
    desktop.terminate()
}

#[test]
#[ignore = "needs the sync engine, which is not on main yet"]
fn cap_offline_edits__conflict_is_decided_on_the_page_of_pending_edits() -> Result<(), Failure> {
    let (home, wrike) = (Home::new("conflict")?, Wrike::start()?);
    let mut desktop = open(&home, &wrike.server.url())?;
    desktop.until("state=\"Synced")?;
    desktop.palette("restore the dinghy")?;
    let sand = wrike.world.sand.clone();
    // Nothing gets through while both change the title.
    wrike.server.sim().faults().rates(Rates { not_sent: 1.0, ..Rates::default() });
    desktop.palette("sand the hull")?;
    let all = ["-M", "ctrl", "-k", "a", "-m", "ctrl"];
    let rename = [&["-k", "Escape", "-s", "300", "-k", "F2", "-s", "300"][..], &all].concat();
    desktop.keys(&[&rename[..], &["Sand it by hand", "-k", "Return"]].concat())?;
    desktop.until("a toast")?;
    let renamed = wrike.server.sim().outside().set_title(&sand, "Sand it by machine");
    renamed.map_err(|error| format!("{error:?}"))?;
    wrike.server.sim().faults().stop();
    desktop.palette("pending edits")?;
    desktop.until("cards=1")?;
    let title = |sim: &Sim| sim.world().task(&sand).and_then(|task| task.title);
    assert_eq!(title(&wrike.server.sim()).as_deref(), Some("Sand it by machine"));
    // The name of the task comes first, and then "Keep mine".
    desktop.keys(&["-k", "Tab", "-s", "100", "-k", "Return"])?;
    wrike.until("my title", |sim| title(sim).as_deref() == Some("Sand it by hand"))?;
    desktop.until("cards=0")?;
    desktop.terminate()
}
