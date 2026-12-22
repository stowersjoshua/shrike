# One writer thread, and the system's news over D-Bus

**Decision.** One thread owns the store and the sync engine; three threads with connections of their own
answer views; tokio carries requests, files and the message buses. News about the network comes from
NetworkManager and news about sleep from logind, both over zbus. The token lives only in the Secret Service.

**Why.** SQLite allows one writer, and an engine that owns it cannot see a state that is not on disk. Views
never wait for a write or the network. `GNetworkMonitor` needs GLib and a main loop of its own, while zbus is
there for the keyring anyway. niri starts no keyring by itself, so a missing or locked one is an ordinary
state: the application works with local data and says what to do.

**Consequences.** After a panic or an error in the engine, the store is opened again and a new engine starts
from what is on disk. Without NetworkManager or logind only time is lost: the engine tries again by itself,
and a jump of the clock tells that the computer slept.

**Enforced by** `runtime::tests::failures`, `runtime::tests::buses`, `runtime::tests::accounts`.
