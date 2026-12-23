//! News from the system: whether there is a network, and when the computer sleeps.
//!
//! NetworkManager is asked directly instead of through `GNetworkMonitor`. The message bus is
//! needed for the keyring anyway, while GLib would bring a C library and a main loop of its own.
//! Without these services nothing is lost but time: the engine tries again by itself, and a jump
//! of the clock tells that the computer slept.

use std::time::Duration;

use futures_util::StreamExt;
use zbus::connection::Builder;

use crate::engine::Input;
use crate::settings::Bus;

#[zbus::proxy(
    interface = "org.freedesktop.NetworkManager",
    default_service = "org.freedesktop.NetworkManager",
    default_path = "/org/freedesktop/NetworkManager"
)]
trait NetworkManager {
    #[zbus(property)]
    fn state(&self) -> zbus::Result<u32>;

    #[zbus(property)]
    fn metered(&self) -> zbus::Result<u32>;
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Login {
    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;
}

/// What NetworkManager's number means, or `None` if it does not know.
fn is_connected(state: u32) -> Option<bool> {
    match state {
        // Asleep, disconnected or disconnecting. 40 is "connecting": wait for what comes of it.
        10..40 => Some(false),
        // Connected to a local network, a site or the internet. A server can be on any of them,
        // for example behind a VPN that NetworkManager does not manage.
        50.. => Some(true),
        _ => None,
    }
}

/// Whether the connection costs money: 1 is "yes" and 3 is "probably", as for a telephone. 0 is
/// "unknown", which counts as not, like everything that NetworkManager cannot tell.
fn is_metered(metered: zbus::Result<u32>) -> bool {
    matches!(metered, Ok(1 | 3))
}

/// How long to wait for the first answer about that.
const ANSWER: Duration = Duration::from_secs(10);

/// Passes on what happens until it is aborted or the bus goes away. `tell_metered` hears something
/// in any case.
pub(crate) async fn listen(bus: Bus, tell: impl Fn(Input), tell_metered: impl Fn(bool)) {
    listen_to(bus, tell, &tell_metered).await;
    tell_metered(false);
}

async fn listen_to(bus: Bus, tell: impl Fn(Input), tell_metered: &impl Fn(bool)) {
    let builder = match &bus {
        Bus::Usual => Builder::system(),
        Bus::At(address) => Builder::address(address.as_str()),
        Bus::None => return,
    };
    if let Err(error) = follow(builder, tell, tell_metered).await {
        tracing::info!(%error, "no news about network and sleep from the system");
    }
}

async fn follow(
    builder: Builder<'_>,
    tell: impl Fn(Input),
    tell_metered: &impl Fn(bool),
) -> zbus::Result<()> {
    let connection = builder.build().await?;
    let login = LoginProxy::new(&connection).await?;
    let mut sleep = login.receive_prepare_for_sleep().await?.fuse();
    let network = NetworkManagerProxy::new(&connection).await?;
    let mut states = network.receive_state_changed().await.fuse();
    let mut costs = network.receive_metered_changed().await.fuse();
    let first = tokio::time::timeout(ANSWER, network.metered()).await;
    tell_metered(first.is_ok_and(is_metered));
    let mut connected = None;
    loop {
        tokio::select! {
            Some(signal) = sleep.next() => {
                let start = signal.args()?.start;
                tracing::info!(start, "the computer sleeps or wakes");
                tell(if start { Input::Asleep } else { Input::Awake });
            }
            Some(change) = states.next() => {
                // An error means that NetworkManager is not running.
                let now = change.get().await.ok().and_then(is_connected);
                if now.is_some() && now != connected {
                    // The first good news is no news.
                    if let Some(now) = now.filter(|now| !*now || connected.is_some()) {
                        tracing::info!(connected = now, "the network changed");
                        tell(Input::Network(now));
                    }
                    connected = now;
                }
            }
            Some(change) = costs.next() => tell_metered(is_metered(change.get().await)),
            else => return Ok(()),
        }
    }
}
