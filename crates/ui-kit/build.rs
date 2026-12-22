//! Packs the icons into the library, so they work without being installed.

fn main() {
    glib_build_tools::compile_resources(
        &["resources"],
        "resources/ui-kit.gresource.xml",
        "ui-kit.gresource",
    );
}
