//! The demo.

use crate::desktop::{Desktop, Failure, Home};

#[test]
fn the_demo_draws_its_first_frame() -> Result<(), Failure> {
    let home = Home::new("frame")?;
    Desktop::start(&home, &[], &["--demo"])?.until("first frame")
}

/// GTK crashes on an announcement for screen readers if there is no bus for them, and every view
/// makes some. Toasts make their own.
#[test]
fn every_view_works_without_a_bus_for_screen_readers() -> Result<(), Failure> {
    let home = Home::new("bus")?;
    let mut desktop = Desktop::start(&home, &[], &["--demo"])?;
    desktop.until("first frame")?;
    // My Work: completing a task shows a toast.
    desktop.keys_until(&["-k", "Down", "-k", "x"], "a toast")?;
    // A folder in the calendar and as a plan. Both say where the cursor went.
    let go_to = ["-k", "Escape", "-M", "ctrl", "-k", "k", "-m", "ctrl", "harbor drone"];
    let open = ["-s", "300", "-k", "Return", "-s", "300", "-M", "ctrl", "-k", "5", "-m", "ctrl"];
    let step = ["-s", "300", "-k", "Down"];
    desktop.keys_until(&[&go_to[..], &open[..], &step[..]].concat(), "CalendarCanvas")?;
    let plan = ["-M", "ctrl", "-k", "4", "-m", "ctrl", "-s", "300", "-k", "Down"];
    desktop.keys_until(&plan, "GanttCanvas")?;
    // It is still there to answer.
    desktop.keys_until(&["-k", "Down"], "GanttCanvas")
}
