//! Packs the application icon and pictures, so that the program shows them without being installed.

fn main() {
    glib_build_tools::compile_resources(
        &["../../data/icons/hicolor", "pictures"],
        "app.gresource.xml",
        "app.gresource",
    );
}
