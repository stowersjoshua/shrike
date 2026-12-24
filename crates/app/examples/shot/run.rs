//! Inside the compositor: opens the window, follows the steps and takes the picture.

use std::cell::{Cell, RefCell};
use std::process::Command;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use adw::prelude::*;
use anyhow::{Context, Result, bail};
use app::{Account, Options, Page};
use demo::DemoBackend;
use demo::known::people;
use gtk::{gdk, gio, glib};
use model::{Backend, Edit, Task};
use ui_kit::{Clock, Density, Palette, Preferences, Style, ViewKind};

use crate::agent::{self, Agent};
use crate::input::{Input, LEFT, RIGHT};
use crate::scene::{Scene, Step, ThemeChange};
use crate::stage::{self, Shown, Staged, StandIn};
use crate::{Job, tree};

pub fn run(job: &Job) -> Result<()> {
    let scene = job.scene()?;
    let (width, height) = scene.size;
    let mode = format!("{width}x{height}");
    let status = Command::new("wlr-randr")
        .args(["--output", "HEADLESS-1", "--custom-mode", &mode])
        .status()
        .context("could not start wlr-randr")?;
    if !status.success() {
        bail!("the compositor refused the size {mode}");
    }
    let mut input = Input::connect(scene.size)?;
    // Out of the way, so that nothing is hovered.
    input.move_to((f64::from(width), f64::from(height)))?;

    let application = adw::Application::builder()
        .application_id(app::APP_ID)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let result = Rc::new(RefCell::new(None));
    let start = RefCell::new(Some((input, scene, job.clone())));
    application.connect_startup(|_| app::init());
    application.connect_activate({
        let result = result.clone();
        move |application| {
            let Some((input, scene, job)) = start.take() else { return };
            let (application, result) = (application.clone(), result.clone());
            let hold = application.hold();
            glib::spawn_future_local(async move {
                let outcome = play(&application, input, &scene, &job).await;
                result.replace(Some(outcome));
                drop(hold);
                application.quit();
            });
        }
    });
    application.run_with_args::<&str>(&[]);
    let outcome = result.take();
    outcome.unwrap_or_else(|| bail!("the application ended too early"))
}

fn change_theme(change: &ThemeChange) -> Result<()> {
    let path = ui_kit::theme_path();
    let folder = path.parent().context("no folder for the theme")?;
    std::fs::create_dir_all(folder)?;
    match change {
        ThemeChange::Rename(from) => {
            let new = folder.join("theme.css.new");
            std::fs::copy(from, &new).with_context(|| format!("no {}", from.display()))?;
            std::fs::rename(new, path)?;
        }
        ThemeChange::InPlace(from) => std::fs::write(path, std::fs::read(from)?)?,
        ThemeChange::Delete => std::fs::remove_file(path)?,
    }
    Ok(())
}

/// How often the main loop is asked whether it gets to run.
const TURN: Duration = Duration::from_millis(10);
/// "Within a second" is what the capability promises. Counting turns instead of reading a clock
/// means a second in which the program could work: on a machine that is busy with other things
/// both get slower together, and an application that waits too long still fails.
const TURNS_ALLOWED: u32 = 100;

struct Player {
    input: Input,
    application: adw::Application,
    options: Options,
    window: Shown,
    backend: DemoBackend,
    frames: Rc<Cell<u64>>,
    /// Turns of the main loop since the theme file was last changed, at most one in [`TURN`].
    turns: Rc<Cell<u32>>,
    /// A key made GTK show the ring around the focus, and no click came after it.
    ring: Rc<Cell<bool>>,
    /// The user closed the window.
    closed: Rc<Cell<bool>>,
    agent: Option<Agent>,
}

async fn play(
    application: &adw::Application,
    input: Input,
    scene: &Scene,
    job: &Job,
) -> Result<()> {
    let settings = gtk::Settings::default().context("no display")?;
    settings.set_gtk_enable_animations(false);
    settings.set_gtk_cursor_blink(false);
    // GNOME's defaults, which nothing provides here.
    settings.set_gtk_decoration_layout(Some("appmenu:close"));
    settings.set_gtk_font_name(Some("Adwaita Sans 11"));
    settings.set_gtk_xft_dpi((96.0 * 1024.0 * scene.text_scale).round() as i32);
    stage::hide_scroll_bars()?;

    let demo = stage::demo(scene.outside.as_deref())?;
    let clock = Clock::fixed(demo.clock().now());
    stage::prepare(&demo, scene.first_sync.as_ref());
    if let Some(version) = &scene.new_version {
        demo.publish(version.clone());
    }
    let backend: Arc<dyn Backend> = Arc::new(Staged {
        demo: demo.clone(),
        first_sync: scene.first_sync.clone(),
        is_uncertain: scene.is_uncertain,
        download: scene.download,
        downloads: Mutex::default(),
        has_no_dictionary: scene.has_no_dictionary,
    });
    let account: Rc<dyn Account> = Rc::new(StandIn {
        person: scene.account.map(|_| stage::person()),
        unsent: scene.account.unwrap_or(0),
        kept: scene.kept,
        answer: scene.answer.clone(),
        backend: backend.clone(),
    });
    // The scene has a home of its own, so this is not the user's file.
    let theme = ui_kit::theme_path();
    if let Some(file) = job.theme.as_ref().or(scene.theme.as_ref()) {
        change_theme(&ThemeChange::Rename(file.clone()))?;
    }
    let agents = agent::agents(backend.clone(), clock.clone());
    let options = Options {
        backend,
        clock,
        theme: Some(theme),
        preferences: Some(Preferences {
            style: if scene.dark { Style::Dark } else { Style::Light },
            density: if scene.comfortable { Density::Comfortable } else { Density::Compact },
        }),
        account: scene.account.map(|_| account.clone()),
        agents,
    };
    options.agents.start();
    let window = match &scene.page {
        Some(page) => {
            let style = match scene.dark {
                true => adw::ColorScheme::ForceDark,
                false => adw::ColorScheme::ForceLight,
            };
            adw::StyleManager::default().set_color_scheme(style);
            Shown::Page(stage::open(page, application, account)?)
        }
        None => Shown::Main(Box::new(app::open(application, options.clone()).await)),
    };
    let turns = Rc::new(Cell::new(0));
    glib::timeout_add_local(TURN, {
        let turns = turns.clone();
        move || {
            turns.set(turns.get() + 1);
            glib::ControlFlow::Continue
        }
    });
    let mut player = Player {
        input,
        application: application.clone(),
        options,
        window,
        backend: demo,
        frames: Rc::default(),
        turns,
        ring: Rc::default(),
        closed: Rc::default(),
        agent: None,
    };
    player.present();
    player.settle().await;
    for step in &scene.steps {
        player.step(step).await.with_context(|| format!("step {step:?}"))?;
        // Two clicks on the same place are a double click only when asked for.
        player.input.pause();
    }
    player.rest().await;
    player.capture(job, scene)
}

impl Player {
    /// Shows the window and follows what happens to it.
    fn present(&self) {
        let window = self.window.window();
        window.connect_realize({
            let frames = self.frames.clone();
            move |window| {
                if let Some(clock) = window.frame_clock() {
                    let frames = frames.clone();
                    clock.connect_after_paint(move |_| frames.set(frames.get() + 1));
                }
            }
        });
        if let Shown::Main(main) = &self.window {
            let (main, closed) = (main.clone(), self.closed.clone());
            window.connect_close_request(move |_| {
                // As the program does it.
                main.let_go();
                closed.set(true);
                glib::Propagation::Stop
            });
        }
        window.present();
        window.connect_focus_visible_notify({
            let ring = self.ring.clone();
            move |window| ring.set(ring.get() || GtkWindowExt::gets_focus_visible(window))
        });
    }

    /// Starts the application again with the same data.
    async fn restart(&mut self) -> Result<()> {
        if !self.closed.take() {
            bail!("the window is still open");
        }
        if let Err(error) = ui_kit::all_saved().await {
            bail!("something is not saved: {error}");
        }
        self.window.window().destroy();
        let window = app::open(&self.application, self.options.clone()).await;
        self.window = Shown::Main(Box::new(window));
        self.present();
        Ok(())
    }

    fn task(&self, title: &str) -> Result<Task> {
        let set = self.window.main()?.context().data.tasks();
        let task = set.tasks.iter().find(|task| task.title == title);
        Ok(task.with_context(|| format!("no task {title} here"))?.clone())
    }

    /// The agent changes a task, or the window asks whether it may.
    async fn agent_status(&mut self, title: &str, status: &str) -> Result<()> {
        let task = self.task(title)?.id;
        let window = self.window.window().clone();
        let agent = self.agent.as_mut().context("add an agent first")?;
        agent.set_status(task, status)?;
        agent
            .answer(|| window.visible_dialog().is_some_and(|d| d.is::<adw::AlertDialog>()))
            .await?;
        Ok(())
    }

    /// Somebody else changes a task.
    fn colleague(&self, title: &str, what: &str, to: &str) -> Result<()> {
        let task = self.task(title)?;
        let catalog = self.window.main()?.context().data.catalog();
        let edit = match what {
            "title" => Edit::SetTitle(task.id, to.to_owned()),
            "start" => {
                let schedule = catalog.calendar.set_start(task.schedule, Some(to.parse()?));
                Edit::SetSchedule(task.id, schedule)
            }
            "due" => {
                let schedule = catalog.calendar.set_due(task.schedule, Some(to.parse()?));
                Edit::SetSchedule(task.id, schedule)
            }
            "status" => {
                let known = catalog.statuses.values().find(|status| status.name == to);
                Edit::SetStatus(task.id, known.with_context(|| format!("no status {to}"))?.id)
            }
            _ => bail!("{what} is not a value that a colleague can change"),
        };
        self.backend.colleague(people::MARA, &edit)?;
        Ok(())
    }

    fn root(&self) -> gtk::Widget {
        self.window.window().clone().upcast()
    }

    /// Waits until nothing has been drawn for a while.
    async fn settle(&self) {
        let display = WidgetExt::display(self.window.window());
        let mut quiet = 0;
        // Five seconds at most: something that never stops moving is part of the picture.
        for _ in 0..250 {
            let before = self.frames.get();
            tree::stop_spinners(self.window.window().upcast_ref());
            display.sync();
            glib::timeout_future(Duration::from_millis(20)).await;
            quiet = if self.frames.get() == before { quiet + 1 } else { 0 };
            if quiet == 3 {
                break;
            }
        }
    }

    /// Brings back the ring around the focus, which GTK takes away three seconds after the last key.
    /// Otherwise the picture would tell how busy the machine was.
    async fn rest(&self) {
        self.window.window().set_focus_visible(self.ring.get());
        self.settle().await;
    }

    async fn go_to(&mut self, to: (f64, f64)) -> Result<()> {
        let from = self.input.position();
        // Small steps, because drags and hover effects follow the path.
        for step in 1..=8 {
            let t = f64::from(step) / 8.0;
            self.input.move_to((from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t))?;
            glib::timeout_future(Duration::from_millis(5)).await;
        }
        self.settle().await;
        Ok(())
    }

    async fn step(&mut self, step: &Step) -> Result<()> {
        if matches!(step, Step::Click(..) | Step::Press(_)) {
            // As if it came more than three seconds after the last key.
            self.window.window().set_focus_visible(false);
            self.ring.set(false);
        }
        match step {
            Step::Open(place, view) => self.open(place, view.as_deref())?,
            Step::Task(title) => {
                let id = self.task(title)?.id;
                self.window.main()?.show_task(id);
            }
            Step::Click(target, click) => {
                let at = tree::find(&self.root(), target)?;
                self.go_to(at).await?;
                let button = if click.right { RIGHT } else { LEFT };
                let modifiers: Vec<_> = click.modifier.into_iter().collect();
                self.input.modifiers(&modifiers, true)?;
                for _ in 0..if click.double { 2 } else { 1 } {
                    self.input.button(button, true)?;
                    self.input.button(button, false)?;
                }
                self.input.modifiers(&modifiers, false)?;
            }
            Step::Hover(target) => {
                let at = tree::find(&self.root(), target)?;
                self.go_to(at).await?;
            }
            Step::Press(target) => {
                let at = tree::find(&self.root(), target)?;
                self.go_to(at).await?;
                self.input.button(LEFT, true)?;
            }
            Step::Release => self.input.button(LEFT, false)?,
            Step::Scroll(target, distance) => {
                let at = tree::find(&self.root(), target)?;
                self.go_to(at).await?;
                self.input.scroll(*distance)?;
            }
            Step::Type(text) => {
                for c in text.chars() {
                    self.input.type_char(c)?;
                }
            }
            Step::Key(key) => self.input.key(key)?,
            Step::Theme(change) => {
                self.turns.set(0);
                change_theme(change)?;
            }
            Step::ExpectColor(name, wanted) => self.expect_color(name, wanted).await?,
            Step::Sync(phase) => self.backend.set_phase(phase.clone()),
            Step::Colleague(title, what, to) => self.colleague(title, what, to)?,
            Step::Agent(name, access) => {
                self.agent = Some(Agent::add(&self.options.agents, name, access.clone()).await?);
            }
            Step::AgentStatus(title, status) => self.agent_status(title, status).await?,
            Step::Restart => self.restart().await?,
            Step::Wait(ms) => glib::timeout_future(Duration::from_millis(*ms)).await,
            Step::Expect(target, wanted) => match (tree::find(&self.root(), target), wanted) {
                (Err(error), true) => return Err(error),
                (Ok(_), false) => bail!("it is on screen"),
                _ => {}
            },
        }
        self.settle().await;
        Ok(())
    }

    /// Reads the color the way canvases do. The limit is the one the capability promises.
    async fn expect_color(&self, name: &str, wanted: &str) -> Result<()> {
        let wanted = gdk::RGBA::parse(wanted).context("not a color")?;
        loop {
            let palette = Palette::current();
            let now = match name {
                "accent" => palette.accent,
                "window-bg" => palette.window_bg,
                "view-bg" => palette.view_bg,
                "sidebar-bg" => palette.sidebar_bg,
                "fg" => palette.fg,
                "today" => palette.today,
                "critical" => palette.critical,
                _ => bail!("{name} is not a color that can be tested"),
            };
            if now.to_str() == wanted.to_str() {
                return Ok(());
            }
            if self.turns.get() > TURNS_ALLOWED {
                bail!("{name} is still {} after a second", now.to_str());
            }
            glib::timeout_future(TURN).await;
        }
    }

    fn open(&self, place: &str, view: Option<&str>) -> Result<()> {
        let page = match place {
            "my-work" => Page::MyWork,
            "recent" => Page::Recent,
            "pending" => Page::Pending,
            title => {
                let catalog = self.backend.catalog();
                let mut found: Vec<_> =
                    catalog.folders.values().filter(|folder| folder.title == title).collect();
                found.sort_by_key(|folder| folder.id);
                let folder = found.first().with_context(|| format!("no folder {title}"))?;
                let view = view.unwrap_or("table");
                let kind = ViewKind::from_id(view).with_context(|| format!("no view {view}"))?;
                Page::Folder(folder.id, kind)
            }
        };
        self.window.main()?.go(page);
        Ok(())
    }

    fn capture(&self, job: &Job, scene: &Scene) -> Result<()> {
        let window = self.window.window();
        let mut dump = tree::dump(window.upcast_ref());
        if (window.width(), window.height()) != scene.size {
            // A tiling compositor would cut this off.
            dump.insert_str(
                0,
                &format!("window does not fit: {}x{}\n", window.width(), window.height()),
            );
        }
        std::fs::write(job.out.with_extension("txt"), dump)?;
        let status = Command::new("grim").args(["-t", "png"]).arg(&job.out).status();
        if !status.context("could not start grim")?.success() {
            bail!("the picture could not be taken");
        }
        Ok(())
    }
}
