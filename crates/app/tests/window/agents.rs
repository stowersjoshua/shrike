//! What the user sees of agents, and what they decide.

use std::ffi::OsStr;

use adw::prelude::*;
use demo::known::{folders, tasks};
use gtk::gio;
use mcp::{Access, Kind, Rule};
use model::{Backend, StatusId, TakenBy};
use ui_kit::ViewKind;

use super::stage::agent::Agent;
use super::stage::{Desktop, Failure, Look, Stage, play, visit};

fn at(name: &str, act: impl AsyncFn(Desktop) -> Result<(), Failure> + 'static) {
    play(name, &[Look::default()], async move |_, desktop| act(desktop).await);
}

fn question(stage: &Stage) -> Option<adw::AlertDialog> {
    let dialog = stage.window.window().visible_dialog()?.downcast::<adw::AlertDialog>().ok()?;
    (dialog.widget_name() == "agent-question").then_some(dialog)
}

async fn status(stage: &Stage) -> Result<StatusId, Failure> {
    Ok(stage.demo.detail(tasks::SHORELINE_DRIFT).await?.task.status)
}

async fn open_agents(stage: &Stage) -> Result<adw::PreferencesDialog, Failure> {
    WidgetExt::activate_action(stage.window.window(), "win.agents", None)?;
    let open = || stage.window.window().visible_dialog().and_downcast();
    stage.until("the preferences are open", || open().is_some()).await?;
    stage.settle().await;
    Ok(open().ok_or("it closed")?)
}

#[test]
fn cap_agents__ask_happens_in_the_window_and_closing_it_means_no() {
    let name = "agents::cap_agents__ask_happens_in_the_window_and_closing_it_means_no";
    at(name, async |desktop| {
        let stage = desktop.open(None).await?;
        stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
        let before = status(&stage).await?;
        let mut agent = Agent::add(&stage.agents, "<Agent>", Access::asking()).await?;
        let asked = || question(&stage).is_some();
        for answer in ["no", "close", "Return", "yes"] {
            agent.set_status(tasks::SHORELINE_DRIFT, "Done")?;
            if agent.answer(asked).await?.is_some() {
                return Err(format!("nobody was asked before {answer}").into());
            }
            stage.settle().await;
            assert_eq!(status(&stage).await?, before);
            let dialog = question(&stage).ok_or("it closed by itself")?;
            assert_eq!(dialog.heading().as_deref(), Some("Allow <Agent> to do this?"));
            match answer {
                "close" => stage.key("Escape").await?,
                // The key that somebody may be pressing when the question comes.
                "Return" => stage.key("Return").await?,
                answer => {
                    dialog.set_close_response(answer);
                    dialog.close();
                }
            }
            let said = agent.answer(|| false).await?.ok_or("no answer")?;
            assert_eq!(said.contains("\"is_error\":true"), answer != "yes", "{said}");
            stage.until("the question is gone", || question(&stage).is_none()).await?;
        }
        assert_ne!(status(&stage).await?, before);
        Ok(())
    });
}

#[test]
fn a_question_goes_away_with_the_agent() {
    at("agents::a_question_goes_away_with_the_agent", async |desktop| {
        let stage = desktop.open(None).await?;
        stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
        let mut agent = Agent::add(&stage.agents, "Agent", Access::asking()).await?;
        agent.set_status(tasks::SHORELINE_DRIFT, "Done")?;
        agent.answer(|| question(&stage).is_some()).await?;
        drop(agent);
        stage.until("the question is gone", || question(&stage).is_none()).await
    });
}

#[test]
fn cap_agents__undo_a_change_from_the_preferences() {
    at("agents::cap_agents__undo_a_change_from_the_preferences", async |desktop| {
        let stage = desktop.open(None).await?;
        stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
        let before = status(&stage).await?;
        let mut agent = Agent::add(&stage.agents, "Agent", Access::trusted()).await?;
        agent.set_status(tasks::SHORELINE_DRIFT, "Done")?;
        agent.answer(|| false).await?;
        assert_ne!(status(&stage).await?, before);

        open_agents(&stage).await?;
        let button = stage.button("Take back").ok_or("no button")?;
        button.grab_focus();
        // Another change comes in above it.
        agent.set_status(tasks::REPLAY_HARNESS, "Done")?;
        agent.answer(|| false).await?;
        stage.settle().await;
        assert!(button.has_focus(), "the focus went away");
        button.emit_clicked();
        let is_back = || stage.agents.host.changes()[1].is_taken_back;
        stage.until("it is taken back", is_back).await?;
        stage.settle().await;
        assert_eq!(status(&stage).await?, before);
        assert!(!button.is_visible());
        Ok(())
    });
}

#[test]
fn cap_agents__register_in_the_preferences_and_set_the_rules() {
    let name = "agents::cap_agents__register_in_the_preferences_and_set_the_rules";
    at(name, async |desktop| {
        let stage = desktop.open(None).await?;
        stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
        open_agents(&stage).await?;
        press(&stage, "agents-add").await?;
        stage.until("a name can be typed", || stage.has_focus_in("agent-name")).await?;
        stage.type_text("Claude").await?;
        stage.key("Return").await?;
        stage.until("there is a key", || stage.named("agent-command").is_some()).await?;
        let command =
            stage.named("agent-command").and_downcast::<gtk::Label>().ok_or("no label")?;
        let key = "a7".repeat(32);
        assert_eq!(
            command.text(),
            format!(
                "claude mcp add --scope user --env SHRIKE_MCP_KEY=shrike_{key} --transport stdio \
                 shrike -- /usr/bin/shrike mcp --demo"
            )
        );
        let client = || stage.agents.host.clients().remove(0);
        assert_eq!((client().name.as_str(), client().access), ("Claude", Access::default()));

        press(&stage, "agent-rules").await?;
        let rule = stage.named("agent-rule-dates").and_downcast::<adw::ComboRow>();
        rule.ok_or("no rule for dates")?.set_selected(1);
        assert_eq!(client().access.rule(Kind::Dates), Rule::Ask);
        assert_eq!(client().access.rule(Kind::Status), Rule::Never);
        // Some folders, and none is chosen yet: that must not mean all.
        let some = stage.named("agent-sees").and_downcast::<adw::SwitchRow>().ok_or("no switch")?;
        some.set_active(true);
        assert_eq!(client().access.folders, Some(Vec::new()));
        some.set_active(false);
        assert_eq!(client().access.folders, None);

        let paused = stage.named("agent-paused").and_downcast::<adw::SwitchRow>();
        paused.ok_or("no switch")?.set_active(true);
        assert!(client().is_paused);
        press(&stage, "agent-remove").await?;
        assert_eq!(stage.agents.host.clients(), Vec::new());
        Ok(())
    });
}

#[test]
fn cap_snapshots__take_and_delete_in_the_preferences() {
    let name = "agents::cap_snapshots__take_and_delete_in_the_preferences";
    at(name, async |desktop| {
        let stage = desktop.open(None).await?;
        stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
        open_agents(&stage).await?;
        press(&stage, "snapshot-take").await?;
        let taken = stage.demo.snapshots().await?;
        assert_eq!(taken.iter().map(|one| one.by).collect::<Vec<_>>(), [TakenBy::User]);
        // One that comes by itself is there at once.
        let mut agent = Agent::add(&stage.agents, "Agent", Access::trusted()).await?;
        agent.set_status(tasks::SHORELINE_DRIFT, "Done")?;
        agent.answer(|| false).await?;
        let is_listed = |title: &str| {
            let mut found = false;
            visit(&stage.root(), &mut |widget| {
                let row = widget.downcast_ref::<adw::ActionRow>();
                found |= row.is_some_and(|row| row.title() == title);
            });
            found
        };
        let both = || is_listed("Taken by you") && is_listed("Before a change by Agent");
        stage.until("both are listed", both).await?;

        // The latest is first.
        let bin = || {
            let mut found = None;
            visit(&stage.root(), &mut |widget| {
                let button = widget.downcast_ref::<gtk::Button>();
                let is_it =
                    |b: &&gtk::Button| b.tooltip_text().as_deref() == Some("Delete this snapshot");
                if let Some(button) = button.filter(is_it) {
                    found.get_or_insert_with(|| button.clone());
                }
            });
            found
        };
        for (answer, left) in [("cancel", 2), ("delete", 1)] {
            bin().ok_or("no button")?.emit_clicked();
            let question =
                || stage.window.window().visible_dialog().and_downcast::<adw::AlertDialog>();
            stage.until("it asks", || question().is_some()).await?;
            stage.settle().await;
            let dialog = question().ok_or("it closed by itself")?;
            dialog.set_close_response(answer);
            dialog.close();
            stage.until("the question is gone", || question().is_none()).await?;
            stage.settle().await;
            assert_eq!(stage.demo.snapshots().await?.len(), left);
        }
        assert_eq!(stage.demo.snapshots().await?[0].by, TakenBy::User);
        stage.until("it is not listed", || !both()).await
    });
}

async fn press(stage: &Stage, name: &str) -> Result<(), Failure> {
    let row = stage.named(name).ok_or_else(|| format!("no {name}"))?;
    row.downcast::<adw::ButtonRow>().map_err(|_| "not a button")?.activate();
    stage.settle().await;
    Ok(())
}

/// All of it: the program that an agent starts, the window, and back.
#[test]
fn cap_agents__read_through_the_program_that_agents_start() {
    let name = "agents::cap_agents__read_through_the_program_that_agents_start";
    at(name, async |desktop| {
        let stage = desktop.open(None).await?;
        let (_, key) = stage.agents.host.add("Agent", Access::default()).await?;
        let program = gio::SubprocessLauncher::new(
            gio::SubprocessFlags::STDIN_PIPE | gio::SubprocessFlags::STDOUT_PIPE,
        );
        program.setenv(mcp::bridge::KEY, key.text(), true);
        let ask = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"query_tasks","arguments":{"text":"Shoreline drift"}}}
"#;
        for _ in 0..100 {
            let words = [env!("CARGO_BIN_EXE_shrike"), "mcp", "--demo"].map(OsStr::new);
            let running = program.spawn(&words)?;
            let (said, _) = running.communicate_utf8_future(Some(ask.to_owned())).await?;
            let said = said.unwrap_or_default();
            assert!(running.is_successful());
            assert!(said.contains(r#""protocolVersion":"2025-06-18""#), "{said}");
            if said.contains("Shoreline drift model") {
                return Ok(());
            }
            // It takes a moment until agents can connect.
            assert!(said.contains("Shrike is not open"), "{said}");
            super::stage::pause(50).await;
        }
        Err("no answer".into())
    });
}
