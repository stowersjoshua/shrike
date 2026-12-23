//! Whether to mark wrong words, and what it takes.

use adw::prelude::*;
use gtk::glib;
use model::{Dictionaries, NoDictionary};
use ui_kit::{LiveData, Toasts};

pub(super) fn group(data: &LiveData, toasts: &Toasts) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder().title("Writing").build();
    // Until the saved choice is there, which takes a moment, nothing can be chosen.
    let row = adw::SwitchRow::builder()
        .title("Check spelling")
        .subtitle("Looking for a dictionary…")
        .sensitive(false)
        .build();
    row.set_widget_name("check-spelling");
    group.add(&row);
    let (spelling, toasts) = (data.spelling().clone(), toasts.clone());
    glib::spawn_future_local(async move {
        row.set_active(spelling.is_on().await);
        row.set_sensitive(true);
        row.connect_active_notify({
            let spelling = spelling.clone();
            move |row| {
                let (spelling, toasts, is_on) = (spelling.clone(), toasts.clone(), row.is_active());
                glib::spawn_future_local(async move {
                    if let Err(error) = spelling.set_on(is_on).await {
                        toasts.error(&format!("Could not save whether to check spelling: {error}"));
                    }
                });
            }
        });
        let text = match spelling.dictionaries().await {
            Ok(found) => state(&found),
            Err(error) => format!("The dictionaries could not be read: {error}"),
        };
        row.set_subtitle(&glib::markup_escape_text(&text));
        // To copy the command from.
        row.set_subtitle_selectable(text.contains("dnf"));
    });
    group
}

/// What is used, and what to do about what is not there.
fn state(found: &Dictionaries) -> String {
    let mut sentences = Vec::new();
    match &found.in_use[..] {
        [] => {}
        [one] => sentences.push(format!("Uses the dictionary {one}.")),
        several => sentences.push(format!("Uses the dictionaries {}.", several.join(", "))),
    }
    for NoDictionary { language, package, problem } in &found.missing {
        sentences.push(match (problem, package) {
            (Some(problem), _) => {
                format!("The dictionary for {language} cannot be read: {problem}.")
            }
            (None, Some(package)) => format!(
                "There is no dictionary for {language}. To install one:\nsudo dnf install {package}"
            ),
            (None, None) => format!("There is no dictionary for {language}."),
        });
    }
    if found.in_use.is_empty() {
        sentences.insert(0, "Nothing is marked.".to_owned());
    }
    // A command is on a line of its own.
    sentences.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(language: &str, package: Option<&str>, problem: Option<&str>) -> NoDictionary {
        let owned = |text: Option<&str>| text.map(str::to_owned);
        NoDictionary {
            language: language.to_owned(),
            package: owned(package),
            problem: owned(problem),
        }
    }

    #[test]
    #[expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]
    fn cap_spelling__quiet_but_the_preferences_say_why() {
        let text = |in_use: &[&str], missing: Vec<NoDictionary>| {
            state(&Dictionaries {
                in_use: in_use.iter().map(|tag| (*tag).into()).collect(),
                missing,
            })
        };
        assert_eq!(text(&["en_US"], vec![]), "Uses the dictionary en_US.");
        assert_eq!(
            text(&[], vec![none("en_US", Some("hunspell-en-US"), None)]),
            "Nothing is marked. There is no dictionary for en_US. To install one:\n\
             sudo dnf install hunspell-en-US"
        );
        assert_eq!(
            text(&["de_DE", "en_US"], vec![none("ja_JP", None, None)]),
            "Uses the dictionaries de_DE, en_US. There is no dictionary for ja_JP."
        );
        assert_eq!(
            text(&[], vec![none("pl_PL", None, Some("its encoding X is not known"))]),
            "Nothing is marked. The dictionary for pl_PL cannot be read: its encoding X is not \
             known."
        );
    }
}
