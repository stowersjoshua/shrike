//! The question before a window closes that could not save everything.

use adw::prelude::*;

use super::Window;

impl Window {
    /// Shows the window again, because something is not saved. Whether to end all the same.
    pub async fn ask_to_lose(&self, error: &str) -> bool {
        let window = &self.shell.window;
        window.present();
        let dialog = adw::AlertDialog::builder()
            .heading("Not everything is saved")
            .body(format!(
                "{error}\n\nIf you close Shrike now, what you did last is lost. Keep it \
                 open to correct the problem, or to copy what you wrote."
            ))
            .build();
        dialog.add_responses(&[("keep", "Keep open"), ("close", "Close anyway")]);
        dialog.set_response_appearance("close", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("keep"));
        dialog.set_close_response("keep");
        let lose = dialog.choose_future(Some(window)).await == "close";
        if lose {
            window.set_visible(false);
        }
        lose
    }
}
