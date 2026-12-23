//! The bar that says that a new version can be installed.

use adw::prelude::*;
use demo::DemoBackend;
use demo::known::folders;
use gtk::glib;
use model::{Backend, NewVersion};
use ui_kit::ViewKind;

use super::stage::{Desktop, Failure, Look, Stage, play};

fn at(name: &str, act: impl AsyncFn(Desktop) -> Result<(), Failure> + 'static) {
    play(name, &[Look::default()], async move |_, desktop| act(desktop).await);
}

fn version(number: &str) -> NewVersion {
    NewVersion { number: number.to_owned(), summary: "The calendar shows weeks.".to_owned() }
}

/// What the bar says, if it is there.
fn bar(stage: &Stage) -> Option<String> {
    let banner = banner(stage)?;
    banner.is_revealed().then(|| banner.title().into())
}

fn banner(stage: &Stage) -> Option<adw::Banner> {
    stage.named("new-version").and_downcast()
}

fn dialog(stage: &Stage) -> Option<adw::AlertDialog> {
    stage.window.window().visible_dialog().and_downcast()
}

fn run(stage: &Stage, action: &str) -> Result<(), glib::BoolError> {
    WidgetExt::activate_action(stage.window.window(), action, None)
}

/// Opens the dialog with what the button of the bar does, and answers.
async fn answer(stage: &Stage, response: &str) -> Result<(), Failure> {
    let banner = banner(stage).ok_or("no bar")?;
    assert_eq!(banner.button_label().as_deref(), Some("What's new"));
    run(stage, &banner.action_name().ok_or("the button does nothing")?)?;
    stage.until("the dialog is there", || dialog(stage).is_some()).await?;
    let dialog = dialog(stage).ok_or("no dialog")?;
    assert!(dialog.body().contains("weeks"), "{}", dialog.body());
    dialog.set_close_response(response);
    dialog.close();
    stage.until("the user knows", || self::dialog(stage).is_none() && bar(stage).is_none()).await
}

#[test]
fn cap_updates__notice_leads_to_the_command() {
    at("updates::cap_updates__notice_leads_to_the_command", async |desktop| {
        let demo = DemoBackend::new();
        let stage = desktop.open_with(None, demo.clone()).await?;
        stage.go(ViewKind::Table, folders::HARBOR_DRONE).await?;
        assert_eq!(bar(&stage), None);
        // While the window is open.
        demo.publish(version("98.0.0"));
        let says = |text: &str| bar(&stage).is_some_and(|bar| bar == text);
        stage.until("the bar is there", || says("Shrike 98.0.0 is available")).await?;
        // A newer one takes its place.
        demo.publish(version("99.0.0"));
        stage.until("the bar is right", || says("Shrike 99.0.0 is available")).await?;

        answer(&stage, "copy").await?;
        let copied = stage.window.window().clipboard().read_text_future().await?;
        assert_eq!(copied.as_deref(), Some("sudo dnf upgrade --refresh shrike"));
        Ok(())
    });
}

#[test]
fn cap_updates__quiet_about_a_skipped_version() {
    at("updates::cap_updates__quiet_about_a_skipped_version", async |desktop| {
        let demo = DemoBackend::new();
        demo.publish(version("98.0.0"));
        let stage = desktop.open_with(None, demo.clone()).await?;
        stage.until("the bar is there", || bar(&stage).is_some()).await?;
        answer(&stage, "later").await?;

        // It comes back with the next start.
        let next = desktop.open_with(None, demo.clone()).await?;
        next.until("the bar is back", || bar(&next).is_some()).await?;
        answer(&next, "skip").await?;
        let last = desktop.open_with(None, demo.clone()).await?;
        last.settle().await;
        assert_eq!(bar(&last), None, "the user does not want it");
        demo.publish(version("99.0.0"));
        last.until("a newer one is told", || bar(&last).is_some()).await?;
        Ok(())
    });
}

#[test]
fn cap_updates__off_asks_nobody() {
    at("updates::cap_updates__off_asks_nobody", async |desktop| {
        let demo = DemoBackend::new();
        let stage = desktop.open_with(None, demo.clone()).await?;
        stage.until("it asks", || demo.is_asked_for_versions()).await?;
        run(&stage, "win.preferences")?;
        let row = || stage.named("new-versions").and_downcast::<adw::SwitchRow>();
        let page = || {
            let dialog = stage.window.window().visible_dialog();
            dialog.and_downcast::<adw::PreferencesDialog>()
        };
        stage.until("the preferences are there", || page().is_some()).await?;
        page().ok_or("no preferences")?.set_visible_page_name("notifications");
        stage.until("the switch is there", || row().is_some()).await?;
        let switch = row().ok_or("no switch")?;
        assert!(switch.is_active());
        switch.set_active(false);
        stage.until("it no longer asks", || !demo.is_asked_for_versions()).await?;
        let saved = demo.load_local("updates".to_owned()).await?;
        assert!(saved.is_some_and(|saved| saved.contains(r#""is_off":true"#)));

        demo.publish(version("99.0.0"));
        let next = desktop.open_with(None, demo.clone()).await?;
        next.settle().await;
        glib::timeout_future(std::time::Duration::from_millis(200)).await;
        assert_eq!(bar(&next), None);
        assert!(!demo.is_asked_for_versions());

        // Switched on again, it says so at once.
        run(&next, "win.preferences")?;
        let page = next.window.window().visible_dialog().and_downcast::<adw::PreferencesDialog>();
        page.ok_or("no preferences")?.set_visible_page_name("notifications");
        next.until("the switch is there", || next.named("new-versions").is_some()).await?;
        let switch = next.named("new-versions").and_downcast::<adw::SwitchRow>();
        let switch = switch.ok_or("no switch")?;
        assert!(!switch.is_active());
        switch.set_active(true);
        next.until("the bar is there", || bar(&next).is_some()).await?;

        // The choice of the user cannot be read, so nobody is asked.
        let odd = DemoBackend::new();
        odd.save_local("updates".to_owned(), "{".to_owned()).await?;
        let unsure = desktop.open_with(None, odd.clone()).await?;
        unsure.settle().await;
        glib::timeout_future(std::time::Duration::from_millis(200)).await;
        assert!(!odd.is_asked_for_versions());
        Ok(())
    });
}
