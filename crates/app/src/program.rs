//! From the start of the program to its end: opens the data, asks who the user is if nobody
//! knows, and does not end before everything is saved.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use adw::prelude::*;
use demo::{DemoBackend, Script};
use gtk::{gio, glib};
use mcp::Data;
use model::{Backend, TaskId};
use runtime::{AccountError, Later, Settings, Start};
use tracing_subscriber::EnvFilter;
use ui_kit::Clock;

use crate::account::{Account, LocalAccount};
use crate::agents::Agents;
use crate::history::Page;
use crate::notify::{self, Notifier};
use crate::trouble::{self, Trouble};
use crate::{APP_ID, Options, Window, sign_in};

/// Opening the data takes a fraction of this. If it does not, the user should see why nothing
/// happens.
const SLOW: Duration = Duration::from_secs(1);
/// A window that was just closed may still be saving, and the next start has to wait for it.
const TRIES: u32 = 10;
const BETWEEN_TRIES: Duration = Duration::from_millis(200);
/// The simulator has data of its own, so that it can never touch the user's.
pub(crate) const SIMULATOR: &str = "SHRIKE_SIM";
/// In the demo, colleagues do things that concern the user, each after so many milliseconds, such
/// as "500,0,3000". Without it, nobody does.
const DEMO_NEWS: &str = "SHRIKE_DEMO_NEWS";
/// How many milliseconds every answer takes in the demo.
const DEMO_LATENCY: &str = "SHRIKE_DEMO_LATENCY";

/// For an agent that has started this program: passes on what it wants to the one with the window,
/// until the agent ends. `demo` is for one that shows invented data.
pub fn talk_to_agent(demo: bool) -> std::io::Result<()> {
    mcp::bridge::run(whose_data(demo, simulator().is_some()))
}

/// Each has a door of its own, so that no agent reaches the wrong tasks.
fn whose_data(is_demo: bool, is_simulator: bool) -> Data {
    match (is_demo, is_simulator) {
        (true, _) => Data::Demo,
        (false, true) => Data::Simulator,
        (false, false) => Data::Account,
    }
}

fn simulator() -> Option<String> {
    std::env::var(SIMULATOR).ok().filter(|address| !address.is_empty())
}

/// Runs until the last window is closed and everything is saved. `demo` shows invented data.
pub fn run(demo: bool, started: Instant) -> glib::ExitCode {
    let simulator = simulator();
    // Both run next to the real thing instead of raising its window.
    let flags = match demo || simulator.is_some() {
        true => gio::ApplicationFlags::NON_UNIQUE,
        false => gio::ApplicationFlags::default(),
    };
    let app = adw::Application::builder().application_id(APP_ID).flags(flags).build();
    glib::set_application_name("Shrike");
    let settings = if demo { None } else { Some(Settings::from_env()) };
    log(settings.as_ref().and_then(|settings| settings.as_ref().ok()));
    let program = Program(Rc::new(Inner {
        app: app.clone(),
        settings,
        simulator,
        started,
        state: RefCell::new(State::Idle),
        news: RefCell::default(),
        again: Cell::new(false),
        notifier: Notifier::new(&app),
        agents: RefCell::default(),
        wanted: Cell::new(None),
    }));
    program.follow_clicks();
    app.connect_startup(move |_| {
        crate::init();
        gtk::Window::set_default_icon_name(APP_ID);
        tracing::debug!(ms = started.elapsed().as_millis(), "startup: toolkit ready");
    });
    app.connect_activate({
        let program = program.clone();
        move |_| program.activate()
    });
    app.connect_shutdown({
        let program = program.clone();
        move |_| program.end(End::Now)
    });
    // SIGHUP: the terminal that it was started from is gone. The others ask it to end.
    for signal in [libc_signal::HUP, libc_signal::INT, libc_signal::TERM] {
        let program = program.clone();
        glib_unix::unix_signal_add_local(signal, move || {
            tracing::info!(signal, "asked to end");
            program.end(End::Now);
            glib::ControlFlow::Continue
        });
    }
    let code = app.run_with_args::<&str>(&[]);
    // The end of a session stops the loop at once. What the user did must still reach the disk.
    let main = glib::MainContext::default();
    while matches!(*program.0.state.borrow(), State::Ending) {
        main.iteration(true);
    }
    code
}

/// The numbers are the same on every system that has GTK 4.
mod libc_signal {
    pub const HUP: i32 = 1;
    pub const INT: i32 = 2;
    pub const TERM: i32 = 15;
}

/// The demo leaves nothing behind, so it only writes to the terminal.
fn log(settings: Option<&Settings>) {
    let problem = match settings.map(runtime::start_logging) {
        Some(Ok(())) => return,
        Some(Err(error)) => Some(error),
        None => None,
    };
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    // It fails if the runtime came as far as this and only its file is missing.
    let _logging =
        tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).try_init();
    if let Some(error) = problem {
        tracing::warn!(%error, "no log is kept");
    }
}

#[derive(Clone)]
struct Program(Rc<Inner>);

struct Inner {
    app: adw::Application,
    /// `None` for the demo.
    settings: Option<Result<Settings, AccountError>>,
    /// The address of the simulator, if it stands in for Wrike.
    simulator: Option<String>,
    started: Instant,
    state: RefCell<State>,
    /// What the next window should tell, such as where a copy of old data is.
    news: RefCell<Option<String>>,
    /// The user started the program again while it was ending.
    again: Cell<bool>,
    notifier: Notifier,
    /// Those that work with the data of the open window.
    agents: RefCell<Option<Agents>>,
    /// What the user clicked on while there was no window that could show it.
    wanted: Cell<Option<Wanted>>,
}

/// What a click on a notification opens.
#[derive(Clone, Copy, Debug)]
enum Wanted {
    Task(TaskId),
    MyWork,
    /// As it is.
    Window,
}

enum State {
    Idle,
    /// With a window only if it takes long.
    Starting(Option<adw::ApplicationWindow>),
    /// Asks for a token, or says why it cannot start.
    Page(adw::ApplicationWindow, Option<Rc<dyn Account>>),
    Open(Window, Option<Rc<dyn Account>>),
    Ending,
}

/// Why the program ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    /// The user closed the window, and can be asked something.
    Closed,
    /// Nobody will answer any more.
    Now,
}

/// What opening the data gave.
enum Opened {
    Demo,
    Ready(LocalAccount, Arc<dyn Backend>),
    SignedOut(LocalAccount),
    AlreadyRunning,
}

impl Program {
    fn activate(&self) {
        if let Some(window) = self.window() {
            return window.present();
        }
        match *self.0.state.borrow() {
            State::Idle => {}
            State::Ending => return self.0.again.set(true),
            State::Starting(_) | State::Page(..) | State::Open(..) => return,
        }
        self.start();
    }

    fn window(&self) -> Option<adw::ApplicationWindow> {
        match &*self.0.state.borrow() {
            State::Starting(window) => window.clone(),
            State::Page(window, _) => Some(window.clone()),
            State::Open(window, _) => Some(window.window().clone()),
            State::Idle | State::Ending => None,
        }
    }

    /// Notifications start actions of the application.
    fn follow_clicks(&self) {
        let task = gio::SimpleAction::new(notify::SHOW_TASK, Some(glib::VariantTy::INT64));
        let this = self.clone();
        task.connect_activate(move |_, id| {
            if let Some(id) = id.and_then(glib::Variant::get) {
                this.show(Wanted::Task(TaskId(id)));
            }
        });
        self.0.app.add_action(&task);
        for (name, wanted) in
            [(notify::SHOW_MY_WORK, Wanted::MyWork), (notify::SHOW_WINDOW, Wanted::Window)]
        {
            let action = gio::SimpleAction::new(name, None);
            let this = self.clone();
            action.connect_activate(move |_, _| this.show(wanted));
            self.0.app.add_action(&action);
        }
    }

    /// Raises the window with this in it, at once or as soon as there is one again.
    fn show(&self, wanted: Wanted) {
        self.0.wanted.set(Some(wanted));
        self.0.notifier.let_to_front(self.window().as_ref());
        self.activate();
        if let State::Open(window, _) = &*self.0.state.borrow() {
            self.show_wanted(window);
        }
    }

    fn show_wanted(&self, window: &Window) {
        match self.0.wanted.take() {
            Some(Wanted::Task(task)) => window.show_task(task),
            Some(Wanted::MyWork) => window.go(Page::MyWork),
            Some(Wanted::Window) => {}
            None => return,
        }
        tracing::debug!("opened from a notification");
    }

    fn start(&self) {
        self.0.state.replace(State::Starting(None));
        // The application would quit before there is a window.
        let hold = self.0.app.hold();
        let this = self.clone();
        glib::timeout_add_local_once(SLOW, move || this.show_that_it_takes_long());
        let this = self.clone();
        glib::spawn_future_local(async move {
            let opened = this.open_data().await;
            if matches!(*this.0.state.borrow(), State::Starting(_)) {
                match opened {
                    Ok(opened) => this.opened(opened).await,
                    Err(error) => this.show_trouble(error).await,
                }
            } else {
                // Asked to end in the meantime.
                this.close_account(opened.ok().and_then(Opened::account)).await;
                this.ended();
            }
            drop(hold);
        });
    }

    async fn open_data(&self) -> Result<Opened, AccountError> {
        let Some(settings) = &self.0.settings else { return Ok(Opened::Demo) };
        let settings = settings.clone()?;
        for _ in 0..TRIES {
            match runtime::start(settings.clone()).await? {
                Start::AlreadyRunning => glib::timeout_future(BETWEEN_TRIES).await,
                Start::SignedOut(accounts) => {
                    return Ok(Opened::SignedOut(LocalAccount::new(
                        accounts,
                        None,
                        self.0.simulator.clone(),
                    )));
                }
                Start::Ready(accounts, backend) => {
                    let account = LocalAccount::new(
                        accounts,
                        Some(backend.clone()),
                        self.0.simulator.clone(),
                    );
                    return Ok(Opened::Ready(account, Arc::new(backend)));
                }
            }
        }
        Ok(Opened::AlreadyRunning)
    }

    async fn opened(&self, opened: Opened) {
        tracing::debug!(ms = self.0.started.elapsed().as_millis(), "startup: data open");
        match opened {
            Opened::Demo => {
                self.show_window(Arc::new(demo()), None).await;
            }
            Opened::Ready(account, backend) => {
                self.show_window(backend, Some(Rc::new(account))).await;
            }
            Opened::SignedOut(account) => self.show_sign_in(Rc::new(account)),
            Opened::AlreadyRunning => {
                let this = self.clone();
                let window = trouble::already_running(&self.0.app, move || this.start_over());
                tracing::warn!("another process has the data");
                self.show_page(window, None);
            }
        }
    }

    /// Puts something else on screen, and removes what was there only then: without a window for a
    /// moment, the desktop would show the one below.
    fn replace(&self, state: State) {
        let old = self.0.state.replace(state);
        match old {
            State::Starting(Some(window)) | State::Page(window, _) => window.destroy(),
            State::Open(window, _) => window.window().destroy(),
            State::Idle | State::Starting(None) | State::Ending => {}
        }
    }

    fn show_that_it_takes_long(&self) {
        if !matches!(*self.0.state.borrow(), State::Starting(None)) {
            return;
        }
        let window = trouble::patience(&self.0.app);
        self.closes(&window);
        window.present();
        self.0.state.replace(State::Starting(Some(window)));
    }

    fn show_page(&self, window: adw::ApplicationWindow, account: Option<Rc<dyn Account>>) {
        self.closes(&window);
        report_first_frame(&window, self.0.started);
        window.present();
        self.replace(State::Page(window, account));
    }

    /// Closing the window ends the program, but not before everything is saved.
    fn closes(&self, window: &adw::ApplicationWindow) {
        let this = self.clone();
        window.connect_close_request(move |_| {
            this.end(End::Closed);
            glib::Propagation::Stop
        });
    }

    async fn show_window(&self, backend: Arc<dyn Backend>, account: Option<Rc<dyn Account>>) {
        let (watched, opened) = self.0.notifier.watch(backend.clone());
        let data = whose_data(self.0.settings.is_none(), self.0.simulator.is_some());
        let agents = Agents::new(backend.clone(), data);
        let options = Options {
            backend: watched,
            clock: Clock::system(),
            theme: Some(ui_kit::theme_path()),
            preferences: None,
            account: account.clone(),
            agents: agents.clone(),
        };
        let is_start = matches!(*self.0.state.borrow(), State::Starting(_));
        let window = crate::open(&self.0.app, options).await;
        if !matches!(*self.0.state.borrow(), State::Starting(_) | State::Page(..)) {
            // Asked to end in the meantime.
            window.window().destroy();
            if is_start {
                self.close_account(account).await;
                self.ended();
            }
            return;
        }
        self.closes(window.window());
        report_first_frame(window.window(), self.0.started);
        // The pane slides in if the window is there already, which looks odd at its first frame.
        self.show_wanted(&window);
        window.window().present();
        window.on_signed_out({
            let (this, account) = (self.clone(), account.clone());
            move || {
                if let Some(account) = &account {
                    this.show_sign_in(account.clone());
                }
            }
        });
        if let Some(news) = self.0.news.take() {
            window.tell(&news);
        }
        self.0.notifier.start(&window, backend, opened);
        agents.start();
        self.0.agents.replace(Some(agents));
        self.replace(State::Open(window, account));
    }

    fn show_sign_in(&self, account: Rc<dyn Account>) {
        tracing::debug!("asking for a token");
        // The page says itself what is kept on this computer.
        self.0.news.take();
        // The next account has other tasks.
        self.0.notifier.stop();
        let this = self.clone();
        glib::spawn_future_local(async move { this.send_agents_away().await });
        self.0.wanted.take();
        let done = {
            let (this, account) = (self.clone(), account.clone());
            move |backend| {
                let (this, account) = (this.clone(), account.clone());
                if let Some(person) = account.person() {
                    this.0.news.replace(Some(format!("Signed in as {person}")));
                }
                glib::spawn_future_local(async move {
                    this.show_window(backend, Some(account)).await;
                });
            }
        };
        let window = sign_in::window(&self.0.app, &account, done);
        self.show_page(window, Some(account));
    }

    async fn show_trouble(&self, error: AccountError) {
        // Not as a field: errors can have names of files in them, and those are fine.
        tracing::error!(%error, "could not start");
        let folder = trouble::data_folder(self.0.simulator.is_some());
        let free = trouble::free_space(&folder).await;
        let settings = self.0.settings.clone().unwrap_or(Err(AccountError::NoHome));
        let aside = |work: fn(Settings) -> Later<PathBuf>| -> Rc<dyn Fn() -> Later<PathBuf>> {
            let settings = settings.clone();
            Rc::new(move || match settings.clone() {
                Ok(settings) => work(settings),
                Err(error) => Box::pin(std::future::ready(Err(error))),
            })
        };
        let (again, moved) = (self.clone(), self.clone());
        let trouble = Trouble {
            error,
            folder,
            free,
            again: Rc::new(move || again.start_over()),
            set_aside: aside(runtime::set_aside),
            sign_out: aside(runtime::sign_out_and_set_aside),
            moved: Rc::new(move |copy: &Path| {
                let copy = crate::preferences::short_path(copy);
                moved.0.news.replace(Some(format!("The copy of your old data is in {copy}")));
                moved.start_over();
            }),
        };
        let window = trouble::window(&self.0.app, trouble);
        if matches!(*self.0.state.borrow(), State::Starting(_)) {
            self.show_page(window, None);
        } else {
            window.destroy();
            self.ended();
        }
    }

    /// From a page that said why it could not start.
    fn start_over(&self) {
        let old = self.0.state.replace(State::Idle);
        self.start();
        if let State::Page(window, _) = old {
            window.destroy();
        }
    }

    fn end(&self, why: End) {
        let state = self.0.state.replace(State::Ending);
        match state {
            State::Idle => {
                self.0.state.replace(State::Idle);
            }
            State::Ending => {}
            // `start` sees it as soon as the data is open.
            State::Starting(window) => {
                if let Some(window) = window {
                    window.destroy();
                }
            }
            State::Page(window, account) => {
                window.set_visible(false);
                self.finish(None, account, why);
                window.destroy();
            }
            State::Open(window, account) => {
                window.let_go();
                self.finish(Some(window), account, why);
            }
        }
    }

    /// Waits until everything is saved. The user sees nothing of it unless it fails.
    fn finish(&self, window: Option<Window>, account: Option<Rc<dyn Account>>, why: End) {
        let hold = self.0.app.hold();
        let this = self.clone();
        glib::spawn_future_local(async move {
            let asked = Instant::now();
            // Some editors save when they lose the focus, but only once the loop is idle.
            glib::timeout_future_with_priority(glib::Priority::LOW, Duration::ZERO).await;
            let saved = ui_kit::all_saved().await;
            if let Err(error) = &saved {
                tracing::error!(%error, "something could not be saved before the end");
            }
            if let (Err(error), Some(window), End::Closed) = (&saved, &window, why)
                && !window.ask_to_lose(error).await
            {
                this.0.state.replace(State::Open(window.clone(), account));
                drop(hold);
                return;
            }
            // What they are writing has to be on disk before the data is closed.
            this.send_agents_away().await;
            this.close_account(account).await;
            this.0.notifier.end().await;
            tracing::info!(ms = asked.elapsed().as_millis(), "everything is saved");
            if let Some(window) = window {
                window.window().destroy();
            }
            this.ended();
            drop(hold);
        });
    }

    async fn send_agents_away(&self) {
        let agents = self.0.agents.take();
        if let Some(agents) = agents {
            agents.host.end().await;
        }
    }

    async fn close_account(&self, account: Option<Rc<dyn Account>>) {
        if let Some(account) = account
            && let Err(error) = account.close().await
        {
            tracing::error!(%error, "the data could not be closed");
        }
    }

    fn ended(&self) {
        self.0.state.replace(State::Idle);
        if self.0.again.take() {
            self.start();
        }
    }
}

impl Opened {
    fn account(self) -> Option<Rc<dyn Account>> {
        match self {
            Self::Ready(account, _) | Self::SignedOut(account) => Some(Rc::new(account)),
            Self::Demo | Self::AlreadyRunning => None,
        }
    }
}

fn demo() -> DemoBackend {
    let milliseconds = |name| {
        let text = std::env::var(name).unwrap_or_default();
        let parts = text.split(',').filter_map(|part| part.trim().parse().ok());
        parts.map(Duration::from_millis).collect::<Vec<_>>()
    };
    let latency = milliseconds(DEMO_LATENCY).first().copied().unwrap_or_default();
    let demo = DemoBackend::interactive_with(latency);
    demo.play(Script::news(&milliseconds(DEMO_NEWS)));
    demo
}

fn report_first_frame(window: &adw::ApplicationWindow, started: Instant) {
    window.connect_realize(move |window| {
        let Some(clock) = window.frame_clock() else { return };
        let handler = Rc::new(RefCell::new(None));
        let id = clock.connect_after_paint({
            let handler = handler.clone();
            move |clock| {
                if let Some(id) = handler.take() {
                    tracing::debug!(ms = started.elapsed().as_millis(), "startup: first frame");
                    clock.disconnect(id);
                }
            }
        });
        handler.replace(Some(id));
    });
}
