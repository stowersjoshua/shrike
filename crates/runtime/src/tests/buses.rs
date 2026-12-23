//! A private message bus with a keyring, a network manager and a sleep service of our own. It has
//! its own address and starts no other services, so it can never reach the ones of the desktop.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use model::{Backend, SyncPhase};
use tempfile::TempDir;
use zbus::fdo;
use zbus::object_server::SignalEmitter;
use zbus::wire::{ObjectPath, OwnedObjectPath, OwnedVariant, Variant};
use zbus::{Connection, interface};

use super::{Bench, engine, ready, until, wait};
use crate::account::start_with;
use crate::settings::{Bus, Settings};

const CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:dir=DIR</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>"#;

pub(super) struct PrivateBus {
    daemon: Child,
    pub address: String,
    _dir: TempDir,
    pub runtime: tokio::runtime::Runtime,
}

impl PrivateBus {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("bus.conf");
        std::fs::write(&config, CONFIG.replace("DIR", dir.path().to_str().unwrap())).unwrap();
        let mut daemon = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address"])
            .stdout(Stdio::piped())
            .spawn()
            .expect("dbus-daemon is in the image");
        let mut address = String::new();
        BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        Self { daemon, address: address.trim().to_owned(), _dir: dir, runtime }
    }

    pub fn bus(&self) -> Bus {
        Bus::At(self.address.clone())
    }

    fn connect(&self) -> Connection {
        let builder = zbus::connection::Builder::address(self.address.as_str());
        self.runtime.block_on(builder.build()).unwrap()
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.daemon.kill();
        let _ = self.daemon.wait();
    }
}

/// Label, attributes and secret.
type Kept = (String, HashMap<String, String>, Vec<u8>);

#[derive(Debug, Default)]
pub(super) struct Drawer {
    /// By the number in the path.
    pub items: BTreeMap<u32, Kept>,
    pub locked: bool,
    /// Whether the user types the password when asked.
    pub opens: bool,
    /// The user has not reacted to the prompt yet.
    pub waits: bool,
    /// How many prompts were shown.
    pub prompts: u32,
    /// The service hangs whenever it is asked for the keyring.
    pub is_silent: bool,
    /// It hangs from the moment that it has shown a prompt.
    pub hangs_at_prompt: bool,
    /// How often somebody asked for the keyring.
    pub asked: u32,
    next: u32,
}

type Content = Arc<Mutex<Drawer>>;
/// Session, parameters, value, content type.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

const SERVICE: &str = "/org/freedesktop/secrets";
const DRAWER: &str = "/org/freedesktop/secrets/collection/login";
const PROMPT: &str = "/org/freedesktop/secrets/prompt/1";
const SESSION: &str = "/org/freedesktop/secrets/session/1";

fn path(text: &str) -> OwnedObjectPath {
    ObjectPath::try_from(text.to_owned()).unwrap().into()
}

struct Service(Content);

#[interface(name = "org.freedesktop.Secret.Service")]
impl Service {
    /// Only without encryption, which clients have to accept.
    #[zbus(out_args("output", "result"))]
    fn open_session(
        &self,
        algorithm: &str,
        _input: Variant<'_>,
    ) -> fdo::Result<(OwnedVariant, OwnedObjectPath)> {
        if algorithm != "plain" {
            return Err(fdo::Error::NotSupported("only plain".into()));
        }
        Ok((Variant::from("").try_to_owned().unwrap(), path(SESSION)))
    }

    async fn read_alias(&self, name: &str) -> OwnedObjectPath {
        self.0.lock().unwrap().asked += 1;
        while self.0.lock().unwrap().is_silent {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        path(if name == "default" { DRAWER } else { "/" })
    }

    #[zbus(out_args("unlocked", "prompt"))]
    fn unlock(&self, objects: Vec<OwnedObjectPath>) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
        if self.0.lock().unwrap().locked {
            (Vec::new(), path(PROMPT))
        } else {
            (objects, path("/"))
        }
    }
}

struct Prompt(Content);

#[interface(name = "org.freedesktop.Secret.Prompt")]
impl Prompt {
    async fn prompt(
        &self,
        _window: &str,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.0.lock().unwrap().prompts += 1;
        while self.0.lock().unwrap().hangs_at_prompt {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let (content, emitter) = (self.0.clone(), emitter.to_owned());
        tokio::spawn(async move {
            while content.lock().unwrap().waits {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let opens = {
                let mut drawer = content.lock().unwrap();
                drawer.locked = !drawer.opens;
                drawer.opens
            };
            let unlocked = Variant::from(if opens { vec![path(DRAWER)] } else { Vec::new() });
            Self::completed(&emitter, !opens, unlocked).await.unwrap();
        });
        Ok(())
    }

    fn dismiss(&self) {}

    #[zbus(signal)]
    async fn completed(
        emitter: &SignalEmitter<'_>,
        dismissed: bool,
        result: Variant<'_>,
    ) -> zbus::Result<()>;
}

struct Collection(Content);

#[interface(name = "org.freedesktop.Secret.Collection")]
impl Collection {
    #[zbus(property)]
    fn locked(&self) -> bool {
        self.0.lock().unwrap().locked
    }

    fn search_items(&self, attributes: HashMap<String, String>) -> Vec<OwnedObjectPath> {
        let drawer = self.0.lock().unwrap();
        let fits = |has: &HashMap<String, String>| {
            attributes.iter().all(|(key, value)| has.get(key) == Some(value))
        };
        let found = drawer.items.iter().filter(|(_, (_, has, _))| fits(has));
        found.map(|(number, _)| path(&format!("{DRAWER}/{number}"))).collect()
    }

    #[zbus(out_args("item", "prompt"))]
    async fn create_item(
        &self,
        properties: HashMap<String, OwnedVariant>,
        secret: Secret,
        replace: bool,
        #[zbus(object_server)] objects: &zbus::ObjectServer,
    ) -> fdo::Result<(OwnedObjectPath, OwnedObjectPath)> {
        let mut properties = properties;
        let mut take =
            |name: &str| properties.remove(&format!("org.freedesktop.Secret.Item.{name}")).unwrap();
        let label = String::try_from(take("Label")).unwrap();
        let attributes = HashMap::<String, String>::try_from(take("Attributes")).unwrap();
        let number = {
            let mut drawer = self.0.lock().unwrap();
            if drawer.locked {
                return Err(fdo::Error::AccessDenied("locked".into()));
            }
            let old = drawer.items.iter().find(|(_, item)| item.1 == attributes).map(|(n, _)| *n);
            let number = match old {
                Some(old) if replace => old,
                _ => {
                    drawer.next += 1;
                    drawer.next
                }
            };
            drawer.items.insert(number, (label, attributes, secret.2));
            number
        };
        let place = path(&format!("{DRAWER}/{number}"));
        objects.at(&place, Item(self.0.clone(), number)).await?;
        Ok((place, path("/")))
    }
}

struct Item(Content, u32);

#[interface(name = "org.freedesktop.Secret.Item")]
impl Item {
    fn get_secret(&self, session: OwnedObjectPath) -> fdo::Result<(Secret,)> {
        let drawer = self.0.lock().unwrap();
        let (_, _, value) =
            drawer.items.get(&self.1).ok_or(fdo::Error::UnknownObject("gone".into()))?;
        Ok(((session, Vec::new(), value.clone(), "text/plain".to_owned()),))
    }

    fn delete(&self) -> OwnedObjectPath {
        self.0.lock().unwrap().items.remove(&self.1);
        path("/")
    }
}

pub(super) struct FakeKeyring {
    pub content: Content,
    connection: Connection,
}

impl FakeKeyring {
    pub fn start(bus: &PrivateBus) -> Self {
        let content = Content::default();
        let connection = bus.connect();
        bus.runtime.block_on(async {
            let objects = connection.object_server();
            objects.at(SERVICE, Service(content.clone())).await.unwrap();
            objects.at(DRAWER, Collection(content.clone())).await.unwrap();
            objects.at(PROMPT, Prompt(content.clone())).await.unwrap();
            connection.request_name("org.freedesktop.secrets").await.unwrap();
        });
        Self { content, connection }
    }

    pub fn stop(&self, bus: &PrivateBus) {
        bus.runtime.block_on(self.connection.release_name("org.freedesktop.secrets")).unwrap();
    }

    pub fn lock(&self, opens: bool) {
        let mut drawer = self.content.lock().unwrap();
        (drawer.locked, drawer.opens) = (true, opens);
    }

    /// Locked, and the user looks at the prompt without doing anything until [`Self::react`].
    pub fn hesitate(&self) {
        let mut drawer = self.content.lock().unwrap();
        (drawer.locked, drawer.waits, drawer.prompts) = (true, true, 0);
    }

    pub fn react(&self, opens: bool) {
        let mut drawer = self.content.lock().unwrap();
        (drawer.opens, drawer.waits) = (opens, false);
    }

    /// From now on it does not answer, or it does again.
    pub fn silence(&self, is_silent: bool) {
        self.content.lock().unwrap().is_silent = is_silent;
    }

    /// Locked, and it shows its prompt but does not answer any more.
    pub fn hang_at_prompt(&self) {
        let mut drawer = self.content.lock().unwrap();
        (drawer.locked, drawer.hangs_at_prompt, drawer.prompts) = (true, true, 0);
    }

    /// How often somebody asked for the keyring.
    pub fn asked(&self) -> u32 {
        self.content.lock().unwrap().asked
    }

    pub fn prompts(&self) -> u32 {
        self.content.lock().unwrap().prompts
    }

    pub fn secrets(&self) -> Vec<String> {
        let drawer = self.content.lock().unwrap();
        let text = |secret: &Vec<u8>| String::from_utf8(secret.clone()).unwrap();
        drawer.items.values().map(|(_, _, secret)| text(secret)).collect()
    }
}

/// The state, and whether it is metered.
struct Network(u32, u32);

#[interface(name = "org.freedesktop.NetworkManager")]
impl Network {
    #[zbus(property)]
    fn state(&self) -> u32 {
        self.0
    }

    #[zbus(property)]
    fn metered(&self) -> u32 {
        self.1
    }
}

struct Login;

#[interface(name = "org.freedesktop.login1.Manager")]
impl Login {
    #[zbus(signal)]
    async fn prepare_for_sleep(emitter: &SignalEmitter<'_>, start: bool) -> zbus::Result<()>;
}

const NETWORK: &str = "/org/freedesktop/NetworkManager";
const LOGIN: &str = "/org/freedesktop/login1";

/// The two services that tell about the computer.
pub(super) struct FakeSystem(Connection);

impl FakeSystem {
    pub fn start(bus: &PrivateBus) -> Self {
        let connection = bus.connect();
        bus.runtime.block_on(async {
            connection.object_server().at(NETWORK, Network(70, 0)).await.unwrap();
            connection.object_server().at(LOGIN, Login).await.unwrap();
            connection.request_name("org.freedesktop.NetworkManager").await.unwrap();
            connection.request_name("org.freedesktop.login1").await.unwrap();
        });
        Self(connection)
    }

    pub fn network(&self, bus: &PrivateBus, state: u32) {
        bus.runtime.block_on(async {
            let network = self.0.object_server().interface::<_, Network>(NETWORK).await.unwrap();
            network.get_mut().await.0 = state;
            network.get().await.state_changed(network.signal_emitter()).await.unwrap();
        });
    }

    pub fn metered(&self, bus: &PrivateBus, metered: u32) {
        bus.runtime.block_on(async {
            let network = self.0.object_server().interface::<_, Network>(NETWORK).await.unwrap();
            network.get_mut().await.1 = metered;
            network.get().await.metered_changed(network.signal_emitter()).await.unwrap();
        });
    }

    pub fn sleep(&self, bus: &PrivateBus, start: bool) {
        bus.runtime.block_on(async {
            let emitter = SignalEmitter::new(&self.0, LOGIN).unwrap();
            Login::prepare_for_sleep(&emitter, start).await.unwrap();
        });
    }
}

#[test]
fn network_and_sleep_are_passed_on() {
    use crate::engine::Input;
    let bus = PrivateBus::new();
    let system = FakeSystem::start(&bus);
    let (sender, receiver) = async_channel::unbounded();
    let tell = move |input| {
        let what = match input {
            Input::Network(true) => "network",
            Input::Network(false) => "no network",
            Input::Asleep => "asleep",
            Input::Awake => "awake",
            other => panic!("{other:?}"),
        };
        sender.try_send(what).unwrap();
    };
    let listening = bus.runtime.spawn(crate::signals::listen(bus.bus(), tell, |_| {}));
    // It may not listen yet, so repeat the first one.
    let first = loop {
        system.sleep(&bus, true);
        let answer =
            async { tokio::time::timeout(Duration::from_millis(50), receiver.recv()).await.ok() };
        if let Some(first) = wait(answer) {
            break first.unwrap();
        }
    };
    assert_eq!(first, "asleep");
    system.sleep(&bus, false);
    let next = || loop {
        match wait(receiver.recv()).unwrap() {
            "asleep" => {}
            other => break other,
        }
    };
    assert_eq!(next(), "awake");
    // From "connected" by way of "disconnected" and "connecting" to "connected" again.
    system.network(&bus, 20);
    assert_eq!(next(), "no network");
    system.network(&bus, 40);
    system.network(&bus, 70);
    assert_eq!(next(), "network");
    listening.abort();
}

#[test]
fn waking_up_gives_up_on_requests_that_cannot_be_answered() {
    let bus = PrivateBus::new();
    let system = FakeSystem::start(&bus);
    let bench = Bench::new();
    let settings = bench.settings().with_buses(Bus::None, bus.bus());
    let (_accounts, backend) = ready(wait(start_with(settings, engine)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());

    // The answer to the next request takes much longer than this test may.
    bench.sim().faults().next(sim::Fault::Slow(Duration::from_secs(120)));
    let slow = bench.sim().requests() + 1;
    until(&backend, "it is on its way", || bench.sim().requests() >= slow);
    let before = backend.sync_status().last_success;
    system.sleep(&bus, true);
    system.sleep(&bus, false);
    until(&backend, "synced again", || {
        let status = backend.sync_status();
        status.phase == SyncPhase::Idle && status.last_success > before
    });
}

#[test]
fn without_services_everything_else_works() {
    let bus = PrivateBus::new();
    let bench = Bench::new();
    let settings = bench.settings().with_buses(Bus::None, bus.bus());
    let (_accounts, backend) = ready(wait(start_with(settings, engine)).unwrap());
    until(&backend, "synced", || backend.sync_status().last_success.is_some());
}

/// Settings that use the keyring, for an account that is not on the simulator.
pub(super) fn with_keyring(dir: &TempDir, bus: &PrivateBus) -> Settings {
    Settings::in_dir(dir.path()).with_buses(bus.bus(), Bus::None)
}
