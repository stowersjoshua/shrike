//! From the language of the desktop to a dictionary.

use std::path::{Path, PathBuf};

/// What a desktop without a language of its own gets.
const DEFAULT: &str = "en_US";

/// Fedora has a package `hunspell-…` for each of these.
const PACKAGES: &str = "af ak am ar as ast az be ber bg bn br ca cop cs csb cv cy da de dsb el en \
    en-AU en-CA en-GB en-US eo es es-AR es-BO es-CL es-CO es-CR es-CU es-DO es-EC es-ES es-GQ \
    es-GT es-HN es-MX es-NI es-PA es-PE es-PH es-PR es-PY es-SV es-US es-UY es-VE et eu fa fj fo \
    fr fur fy ga gd gl grc gu gv haw he hi hil hr hsb ht hu hy ia id is it ka kk km kn ko ku ky la \
    lb ln lt lv mai mg mi mk ml mn mos mr ms mt nb nds ne nl nn nr nso ny oc om or pa pl pt pt-BR \
    qu quh ro ru rw sc se shs si sk sl smj so sq sr ss st sv sw ta te tet th ti tk tl tn tpi tr ts \
    uk ur uz ve vi wa xh yi zu";

/// The languages of the desktop, the preferred one first. `variable` reads the environment.
pub fn languages(variable: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let set = |name| variable(name).filter(|value| !value.is_empty());
    let locale = set("LC_ALL").or_else(|| set("LC_MESSAGES")).or_else(|| set("LANG"));
    let Some(locale) = locale.as_deref().and_then(language) else {
        // As gettext does, which then ignores the list as well.
        return vec![DEFAULT.to_owned()];
    };
    let list = set("LANGUAGE").unwrap_or_default();
    let mut languages = Vec::new();
    for language in list.split(':').filter_map(language) {
        if !languages.contains(&language) {
            languages.push(language);
        }
    }
    if languages.is_empty() { vec![locale] } else { languages }
}

/// "de_DE" for "de_DE.UTF-8@euro". Nothing for "C", and for what could not be a file name.
fn language(locale: &str) -> Option<String> {
    let (locale, variant) = locale.split_once('@').unwrap_or((locale, ""));
    let name = locale.split('.').next()?.replace('-', "_");
    let is_name = name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !is_name || matches!(name.as_str(), "" | "C" | "POSIX") {
        return None;
    }
    // In another script. The usual dictionary would call every word wrong.
    Some(if variant == "latin" { format!("{name}_Latn") } else { name })
}

/// The part before the region.
fn family(language: &str) -> &str {
    language.split('_').next().unwrap_or(language)
}

/// Whether one dictionary will do for both, because one of them does not name a region.
pub(crate) fn is_covered(language: &str, by: &str) -> bool {
    language == by || (language == family(by))
}

/// Finds `<tag>.aff` and `<tag>.dic` in the first folder that has the language. If its region has
/// none, another one is better than nothing.
pub(crate) fn find(language: &str, folders: &[PathBuf]) -> Option<(String, PathBuf)> {
    let has = |folder: &Path, tag: &str| {
        folder.join(format!("{tag}.aff")).is_file() && folder.join(format!("{tag}.dic")).is_file()
    };
    let first = |tag: &str| {
        let folder = folders.iter().find(|folder| has(folder, tag))?;
        Some((tag.to_owned(), folder.clone()))
    };
    if let Some(found) = first(language) {
        return Some(found);
    }
    if language.ends_with("_Latn") {
        return None;
    }
    let family = family(language);
    let usual = match family {
        "en" => DEFAULT.to_owned(),
        _ => format!("{family}_{}", family.to_uppercase()),
    };
    first(family).or_else(|| first(&usual)).or_else(|| {
        let names = folders.iter().filter_map(|folder| std::fs::read_dir(folder).ok()).flatten();
        let mut tags: Vec<_> = names
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().into_string().ok()?;
                let tag = name.strip_suffix(".dic")?;
                tag.strip_prefix(family)?.starts_with('_').then(|| tag.to_owned())
            })
            .collect();
        tags.sort();
        tags.iter().find_map(|tag| first(tag))
    })
}

/// The package to install for a language.
pub(crate) fn package(language: &str) -> Option<String> {
    let language = language.replace('_', "-");
    let family = language.split('-').next().unwrap_or(&language);
    let has = |name: &&str| PACKAGES.split_whitespace().any(|package| package == *name);
    let name = [language.as_str(), family].into_iter().find(has)?;
    Some(format!("hunspell-{name}"))
}

#[cfg(test)]
mod tests {
    use super::{is_covered, languages, package};

    fn from(set: &[(&str, &str)]) -> Vec<String> {
        languages(|name| {
            set.iter().find(|(known, _)| *known == name).map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn the_language_is_that_of_the_desktop() {
        assert_eq!(from(&[("LANG", "en_US.UTF-8")]), ["en_US"]);
        assert_eq!(from(&[("LANG", "en_US.UTF-8"), ("LC_ALL", "de_AT@euro")]), ["de_AT"]);
        assert_eq!(from(&[("LC_ALL", ""), ("LC_MESSAGES", "pt-BR"), ("LANG", "C")]), ["pt_BR"]);
        let list = [("LANG", "de_DE.UTF-8"), ("LANGUAGE", "de_DE:en_GB:de:de_DE")];
        assert_eq!(from(&list), ["de_DE", "en_GB", "de"]);
        assert_eq!(from(&[("LANG", "sr_RS@latin")]), ["sr_RS_Latn"]);
    }

    #[test]
    fn without_one_it_is_american_english() {
        assert_eq!(from(&[]), ["en_US"]);
        assert_eq!(from(&[("LANG", "C.UTF-8"), ("LANGUAGE", "de")]), ["en_US"]);
        assert_eq!(from(&[("LC_ALL", "POSIX"), ("LANG", "de_DE")]), ["en_US"]);
        assert_eq!(from(&[("LANG", "../../etc/passwd")]), ["en_US"], "never a path");
    }

    #[test]
    fn packages_are_those_of_fedora() {
        let name = |language| package(language).unwrap_or_default();
        assert_eq!(name("en_US"), "hunspell-en-US");
        assert_eq!(name("en_NZ"), "hunspell-en");
        assert_eq!(name("pt_PT"), "hunspell-pt");
        assert_eq!(name("de_DE"), "hunspell-de");
        assert_eq!(package("ja_JP"), None);
    }

    #[test]
    fn a_language_without_a_region_needs_no_second_dictionary() {
        assert!(is_covered("en", "en_GB") && is_covered("en_GB", "en_GB"));
        assert!(!is_covered("en_US", "en_GB") && !is_covered("e", "en_GB"));
    }
}
