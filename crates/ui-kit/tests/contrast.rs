//! Every text style can be read on everything that it can be on: the contrast is computed from the
//! colors that GTK gives to labels, in all styles, with all accent colors of GNOME and with
//! palettes from a wallpaper.
//!
//! The window tests of the application measure the same in its views, but with fewer colors.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a helper that fails is a failed test"
)]
#![expect(clippy::print_stdout, reason = "the outer process reads that the test passed")]
#![expect(non_snake_case, reason = "capability tests are named cap_<capability>__<criterion>")]

use std::os::unix::fs::PermissionsExt;
use std::process::Command;

use gtk::gdk::{self, RGBA};
use gtk::prelude::*;
use ui_kit::{Palette, color};

const INSIDE: &str = "UI_KIT_TEST_INSIDE";
const PASSED: &str = "passed on the desktop";

/// What WCAG asks for text.
const TEXT: f32 = 4.5;
/// And for shapes that tell something, such as the outline of a checkbox.
const SHAPE: f32 = 3.0;

const ACCENTS: [&str; 9] =
    ["blue", "teal", "green", "yellow", "orange", "red", "pink", "purple", "slate"];

const WALLPAPERS: [(&str, &str); 2] = [
    ("plum", include_str!("../../../tests/golden/themes/matugen-plum.css")),
    ("moss", include_str!("../../../tests/golden/themes/matugen-moss.css")),
];

/// What lies between a background and its text. The gray is that of libadwaita under the selected
/// row of a sidebar and under a menu entry.
const NOTHING: &str = "transparent";
const HOVER: &str = "var(--hover-color)";
const SELECTED: &str = "var(--selected-color)";
const GRAY: &str = "color-mix(in srgb, currentColor 10%, transparent)";
const OFFTIME: &str = "var(--offtime-color)";

/// Only for shapes.
const FAINT: &str = "--faint-color";

/// The backgrounds with text, as `--<name>-bg-color`, and what can lie on them. Views draw
/// either the pointer or the selection, never both.
const SURFACES: [(&str, &[&str]); 7] = [
    ("window", &[NOTHING, HOVER, SELECTED, GRAY]),
    ("view", &[NOTHING, HOVER, SELECTED, GRAY, OFFTIME]),
    ("headerbar", &[NOTHING, HOVER, GRAY]),
    ("sidebar", &[NOTHING, HOVER, SELECTED, GRAY]),
    ("card", &[NOTHING, HOVER, SELECTED]),
    ("popover", &[NOTHING, HOVER, SELECTED, GRAY]),
    ("dialog", &[NOTHING, HOVER, SELECTED, GRAY]),
];

/// Text with a color of its own, `--<name>-color`, and where it is.
const COLORED: [(&str, &str, &[&str]); 9] = [
    // Dates in the table and the chosen month of the calendar. On cards it is only for shapes.
    ("today", "view", &[NOTHING, HOVER, SELECTED]),
    ("today", "popover", &[NOTHING, HOVER, SELECTED]),
    // Late dates; what is wrong with a value; approvals, which are on a gray card.
    ("error", "view", &[NOTHING, HOVER, SELECTED]),
    ("error", "window", &[NOTHING, HOVER]),
    ("error", "popover", &[NOTHING, HOVER]),
    ("success", "window", &[NOTHING, HOVER]),
    ("warning", "window", &[NOTHING, HOVER]),
    // Links in descriptions and comments.
    ("accent", "window", &[NOTHING, HOVER]),
    ("accent", "view", &[NOTHING]),
];

/// Runs the test in a compositor: this process starts itself again there, for that test alone.
fn on_a_display(name: &str, high_contrast: bool, test: impl FnOnce()) {
    if std::env::var_os(INSIDE).is_some() {
        adw::init().expect("a display");
        ui_kit::init();
        assert_eq!(adw::StyleManager::default().is_high_contrast(), high_contrast);
        test();
        println!("{PASSED}");
        return;
    }
    let home = std::env::temp_dir().join(format!("contrast-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut command = Command::new("timeout");
    command
        .args(["60", "dbus-run-session", "--", "cage", "--"])
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env(INSIDE, "1")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env("XDG_RUNTIME_DIR", &home)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("GDK_BACKEND", "wayland")
        .env("GDK_DEBUG", "no-portals,default-settings")
        .env("GSETTINGS_BACKEND", "memory")
        .env("GSK_RENDERER", "cairo")
        .env("GTK_A11Y", "none");
    if high_contrast {
        command.env("ADW_DEBUG_HIGH_CONTRAST", "1");
    }
    let output = command.output().expect("run this with ./dev/run, which has the compositor");
    std::fs::remove_dir_all(&home).unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    let wrong = String::from_utf8_lossy(&output.stderr);
    assert!(said.contains(PASSED), "{name} did not get to its end:\n{said}\n{wrong}");
}

/// Evaluates CSS colors the way that labels in the application get them.
struct Eye {
    rule: gtk::CssProvider,
}

impl Eye {
    /// A color in a place whose text has the color `on`.
    fn color(&self, on: &str, css: &str) -> RGBA {
        let rules = format!(".eye {{ color: {on}; }} .eye-probe {{ color: {css}; }}");
        self.rule.load_from_string(&rules);
        // New ones, because what GTK knows about old ones is only renewed by the main loop.
        let place = gtk::Box::builder().css_classes(["eye"]).build();
        let probe = gtk::Label::builder().css_classes(["eye-probe"]).build();
        place.append(&probe);
        probe.color()
    }
}

/// Rules above those of the application.
fn provider(display: &gdk::Display) -> gtk::CssProvider {
    let provider = gtk::CssProvider::new();
    provider.connect_parsing_error(|_, _, error| panic!("a mistake in this test: {error}"));
    let priority = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 60;
    gtk::style_context_add_provider_for_display(display, &provider, priority);
    provider
}

/// A background with a layer on it, as it looks behind text of the color `on`.
fn painted(eye: &Eye, on: &str, surface: &str, layer: &str) -> RGBA {
    // Cards may be translucent, and lie on a view.
    let view = eye.color(on, "var(--view-bg-color)");
    let bare = color::over(eye.color(on, &format!("var(--{surface}-bg-color)")), view);
    color::over(eye.color(on, layer), bare)
}

/// Everything that is hard to read with the colors of now.
fn hard_to_read(eye: &Eye, look: &str) -> Vec<String> {
    let mut bad = Vec::new();
    let mut check = |style: &str, text: RGBA, surface: &str, layer: &str, below: RGBA| {
        let ratio = color::contrast(color::over(text, below), below);
        let least = if style == FAINT { SHAPE } else { TEXT };
        if ratio < least {
            bad.push(format!("{look}: {style} on {surface} with {layer}: {ratio:.2}, not {least}"));
        }
    };
    // libadwaita fades .dimmed, descriptions and placeholders with this.
    let faded = eye.color("black", "color-mix(in srgb, black var(--dim-opacity), transparent)");
    for (surface, places) in SURFACES {
        let on = format!("var(--{surface}-fg-color)");
        let plain = eye.color(&on, "currentColor");
        for layer in places {
            let below = painted(eye, &on, surface, layer);
            check("plain text", plain, surface, layer, below);
            check(FAINT, eye.color(&on, "var(--faint-color)"), surface, layer, below);
            check("--dim-color", eye.color(&on, "var(--dim-color)"), surface, layer, below);
            let dimmed = color::alpha(plain, plain.alpha() * faded.alpha());
            check(".dimmed", dimmed, surface, layer, below);
        }
    }
    // Buttons that suggest something, also under the pointer, and the chosen day of a calendar.
    let text = eye.color("black", "var(--accent-fg-color)");
    let below = color::behind_text(eye.color("black", "var(--accent-bg-color)"), text, TEXT);
    check("text", text, "the accent color", NOTHING, below);
    let shade = color::over(color::alpha(color::away_from(text), 0.1), below);
    check("text", text, "the accent color", HOVER, shade);
    for (name, surface, places) in COLORED {
        let on = format!("var(--{surface}-fg-color)");
        let text = eye.color(&on, &format!("var(--{name}-color)"));
        for layer in places {
            check(name, text, surface, layer, painted(eye, &on, surface, layer));
        }
    }
    bad
}

fn all_can_be_read() {
    let display = gdk::Display::default().unwrap();
    let (eye, theme) = (Eye { rule: provider(&display) }, provider(&display));
    let known = eye.color("black", "var(--accent-text-bg-color)");
    let computed = Palette::current().accent_text_bg;
    assert_eq!(known.to_str(), computed.to_str(), "the stylesheets have it");
    let mut bad = Vec::new();
    for (style, scheme) in
        [("light", adw::ColorScheme::ForceLight), ("dark", adw::ColorScheme::ForceDark)]
    {
        let manager = adw::StyleManager::default();
        manager.set_color_scheme(scheme);
        assert_eq!(manager.is_dark(), style == "dark");
        theme.set_prefers_color_scheme(match style {
            "dark" => gtk::InterfaceColorScheme::Dark,
            _ => gtk::InterfaceColorScheme::Light,
        });
        for accent in ACCENTS {
            theme.load_from_string(&format!(
                ":root {{ --accent-bg-color: var(--accent-{accent}); }}"
            ));
            bad.extend(hard_to_read(&eye, &format!("{style}, {accent}")));
        }
        for (name, css) in WALLPAPERS {
            theme.load_from_string(css);
            bad.extend(hard_to_read(&eye, &format!("{style}, {name}")));
        }
    }
    assert!(bad.is_empty(), "too little contrast:\n{}", bad.join("\n"));
}

#[test]
fn cap_adaptive__styles_with_all_colors() {
    on_a_display("cap_adaptive__styles_with_all_colors", false, all_can_be_read);
}

#[test]
fn cap_adaptive__styles_with_all_colors_high_contrast() {
    let name = "cap_adaptive__styles_with_all_colors_high_contrast";
    on_a_display(name, true, all_can_be_read);
}
