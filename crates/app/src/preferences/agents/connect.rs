//! Adding an agent, and the page with its key.

use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use mcp::{Access, ClientId, Data, Key};
use serde_json::json;
use ui_kit::Saving;

use super::{Around, client, subpage};
use crate::agents::Agents;
use crate::program::SIMULATOR;

/// What an agent can begin with. Everything can be changed later.
struct Beginning {
    title: &'static str,
    about: &'static str,
    access: fn() -> Access,
}

const BEGINNINGS: [Beginning; 3] = [
    Beginning {
        title: "Read only",
        about: "It sees everything and changes nothing",
        access: Access::default,
    },
    Beginning {
        title: "Ask before each change",
        about: "Shrike shows you what will change, and you decide",
        access: Access::asking,
    },
    Beginning {
        title: "Change without asking",
        about: "It still asks before it mentions people, attaches files or deletes something",
        access: Access::trusted,
    },
];

/// Asks for a name and what the agent may do.
pub(super) fn add(around: &Around) -> adw::NavigationPage {
    let page = adw::PreferencesPage::new();
    let naming = adw::PreferencesGroup::new();
    let name = adw::EntryRow::builder().title("Name").build();
    name.set_widget_name("agent-name");
    naming.add(&name);
    page.add(&naming);
    let choosing = adw::PreferencesGroup::builder()
        .title("What it may do")
        .description("You can choose this in detail afterward.")
        .build();
    let mut checks: Vec<gtk::CheckButton> = Vec::new();
    for beginning in &BEGINNINGS {
        let check = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
        check.set_group(checks.first());
        check.set_active(checks.is_empty());
        let row = adw::ActionRow::builder()
            .title(beginning.title)
            .subtitle(beginning.about)
            .activatable_widget(&check)
            .build();
        row.add_prefix(&check);
        choosing.add(&row);
        checks.push(check);
    }
    page.add(&choosing);
    let last = adw::PreferencesGroup::new();
    let done = adw::ButtonRow::builder().title("Add").sensitive(false).build();
    // Not through the builder, which would drop the classes that make it a button.
    done.add_css_class("suggested-action");
    done.set_widget_name("agent-add");
    last.add(&done);
    page.add(&last);

    name.connect_changed({
        let done = done.downgrade();
        move |name| {
            if let Some(done) = done.upgrade() {
                done.set_sensitive(!name.text().trim().is_empty());
            }
        }
    });
    let (field, button) = (name.downgrade(), done.downgrade());
    let around = around.clone();
    let finish = Rc::new(move || {
        let (Some(name), Some(done)) = (field.upgrade(), button.upgrade()) else { return };
        // A second press while the first one is saved would add another one.
        if !done.is_sensitive() {
            return;
        }
        done.set_sensitive(false);
        let chosen = checks.iter().position(CheckButtonExt::is_active).unwrap_or_default();
        let access = (BEGINNINGS[chosen].access)();
        let (reply, around) = (around.agents.host.add(&name.text(), access), around.clone());
        let saving = Saving::begin();
        glib::spawn_future_local(async move {
            match reply.await {
                Ok((id, key)) => {
                    around.pop();
                    around.push(&show_key(&around, id, &key));
                }
                Err(error) => {
                    around.toasts.error(&format!("Could not add the agent: {error}"));
                    done.set_sensitive(true);
                }
            }
            saving.done();
        });
    });
    done.connect_activated({
        let finish = finish.clone();
        move |_| finish()
    });
    name.connect_entry_activated(move |_| finish());
    let page = subpage("Add an agent", "add-agent", &page);
    page.connect_shown(move |_| {
        name.grab_focus();
    });
    page
}

/// The only time that the key is there to see.
pub(super) fn show_key(around: &Around, id: ClientId, key: &Key) -> adw::NavigationPage {
    let page = adw::PreferencesPage::new();
    let claude = adw::PreferencesGroup::builder()
        .title("Claude Code")
        .description(
            "Run this in a terminal. It contains the key, which is shown only now: whoever has it \
             can do on this computer what you allow the agent.",
        )
        .build();
    claude.add(&copied(&command(&around.agents, key), "Copy command", "agent-command"));
    page.add(&claude);
    let others = adw::PreferencesGroup::builder()
        .title("Other programs")
        .description(
            "Most read their MCP servers from a file with this in it. If there is a time limit \
             for tools, set it to a minute or more, so that you have time to answer questions.",
        )
        .build();
    others.add(&copied(&settings(&around.agents, key), "Copy settings", "agent-settings"));
    page.add(&others);
    let more = adw::PreferencesGroup::new();
    let rules = adw::ButtonRow::builder()
        .title("Choose what it may see and change")
        .end_icon_name("go-next-symbolic")
        .build();
    rules.set_widget_name("agent-rules");
    let around = around.clone();
    rules.connect_activated(move |_| {
        if let Some(page) = client::page(&around, id) {
            around.pop();
            around.push(&page);
        }
    });
    more.add(&rules);
    page.add(&more);
    subpage("Connect the agent", "agent-key", &page)
}

fn copied(text: &str, button: &str, name: &str) -> gtk::Widget {
    let label = gtk::Label::builder()
        .label(text)
        .selectable(true)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::Char)
        .css_classes(["command"])
        .build();
    label.set_widget_name(name);
    // GTK selects all of the text with the focus, which looks as if it were copied already.
    label.set_focusable(false);
    let copy = gtk::Button::builder().label(button).halign(gtk::Align::End).build();
    let text = text.to_owned();
    copy.connect_clicked(move |copy| {
        copy.clipboard().set_text(&text);
        copy.set_label("Copied");
    });
    let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
    content.append(&label);
    content.append(&copy);
    content.upcast()
}

/// What the agent has to start, after the path of the program.
fn arguments(data: Data) -> Vec<&'static str> {
    match data {
        Data::Demo => vec!["mcp", "--demo"],
        Data::Account | Data::Simulator => vec!["mcp"],
    }
}

/// The environment that the agent needs besides the key.
fn environment(data: Data) -> Option<(&'static str, &'static str)> {
    // Whether it is set is all that counts there.
    (data == Data::Simulator).then_some((SIMULATOR, "1"))
}

fn command(agents: &Agents, key: &Key) -> String {
    let more = environment(agents.data).map(|(name, value)| format!(" {name}={value}"));
    let program = quoted(&agents.program.to_string_lossy());
    let arguments = arguments(agents.data).join(" ");
    // The kind of transport stands between, because the option before it takes all that follow.
    format!(
        "claude mcp add --scope user --env {}={}{} --transport stdio shrike -- {program} \
         {arguments}",
        mcp::bridge::KEY,
        key.text(),
        more.unwrap_or_default(),
    )
}

/// For a shell, but only if it needs that.
fn quoted(path: &str) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "/._-+".contains(c);
    match path.chars().all(is_plain) {
        true => path.to_owned(),
        false => format!("'{}'", path.replace('\'', r"'\''")),
    }
}

fn settings(agents: &Agents, key: &Key) -> String {
    let mut server = json!({
        "command": agents.program.to_string_lossy(),
        "args": arguments(agents.data),
        "env": { mcp::bridge::KEY: key.text() },
    });
    if let Some((name, value)) = environment(agents.data) {
        server["env"][name] = json!(value);
    }
    let all = json!({ "mcpServers": { "shrike": server } });
    // The alternate form has line breaks. Writing it cannot fail.
    format!("{all:#}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_of_the_simulator_does_not_knock_at_the_account() {
        assert_eq!(environment(Data::Simulator), Some(("SHRIKE_SIM", "1")));
        assert_eq!(environment(Data::Account), None);
    }

    #[test]
    fn a_path_is_quoted_for_the_shell_only_if_it_has_to_be() {
        assert_eq!(quoted("/usr/bin/shrike"), "/usr/bin/shrike");
        assert_eq!(quoted("/home/me/My tools/it's"), r"'/home/me/My tools/it'\''s'");
    }
}
