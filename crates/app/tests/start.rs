//! Starts the real program in a headless compositor. The screenshot tool has a `main` of its own,
//! so nothing else would notice that this one is broken.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

#[test]
fn the_demo_draws_its_first_frame() -> Result<(), Box<dyn std::error::Error>> {
    let home = std::env::temp_dir().join(format!("wrike-client-start-{}", std::process::id()));
    std::fs::create_dir_all(&home)?;
    let mut permissions = std::fs::metadata(&home)?.permissions();
    std::os::unix::fs::PermissionsExt::set_mode(&mut permissions, 0o700);
    std::fs::set_permissions(&home, permissions)?;

    let mut child = Command::new("timeout")
        .args(["20", "cage", "--", env!("CARGO_BIN_EXE_wrike-client"), "--demo"])
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("DISPLAY")
        .env("XDG_RUNTIME_DIR", &home)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("DBUS_SESSION_BUS_ADDRESS", "disabled:")
        .env("WLR_BACKENDS", "headless")
        .env("WLR_RENDERER", "pixman")
        .env("WLR_LIBINPUT_NO_DEVICES", "1")
        .env("GDK_BACKEND", "wayland")
        .env("GDK_DEBUG", "no-portals")
        .env("GSETTINGS_BACKEND", "memory")
        .env("GSK_RENDERER", "cairo")
        .env("RUST_LOG", "wrike_client=debug")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("run this with ./dev/run, which has the compositor: {error}"))?;
    let mut log = Vec::new();
    let mut drawn = false;
    if let Some(stderr) = child.stderr.take() {
        for line in BufReader::new(stderr).lines() {
            let line = line?;
            drawn = line.contains("first frame");
            log.push(line);
            if drawn {
                break;
            }
        }
    }
    // `timeout` passes the signal on to the compositor, which ends the program.
    let _stopped = Command::new("kill").arg(child.id().to_string()).status();
    child.wait()?;
    std::fs::remove_dir_all(&home)?;
    assert!(drawn, "the program ended before it drew anything:\n{}", log.join("\n"));
    Ok(())
}
