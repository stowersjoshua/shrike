//! Packs the application icon, so that the program shows it without being installed.

fn main() {
    glib_build_tools::compile_resources(
        &["../../data/icons/hicolor"],
        "app.gresource.xml",
        "app.gresource",
    );
}
