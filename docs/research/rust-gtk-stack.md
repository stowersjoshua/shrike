# Rust + GTK stack decisions

Versions checked 2026-12-21 (crates.io, Fedora mdapi, upstream sources). **Measured** marks results from a throwaway app in the Fedora 45 dev container: debug build, software rendering, no GPU. Those numbers show behaviour, not real-hardware speed.

## 1. Toolkit

**Floor: Fedora 44.** It ships GTK 4.22.5, libadwaita 1.9.4 and GLib 2.88; Fedora 45 ships 4.24, 1.10 and 2.90 ([mdapi](https://mdapi.fedoraproject.org/f44/srcpkg/gtk4)). Fedora 43 is reaching end of life this month.

```toml
gtk = { package = "gtk4", version = "0.11.5", features = ["gnome_50", "blueprint"] }
adw = { package = "libadwaita", version = "0.9.2", features = ["v1_9", "gtk_v4_22"] }
```

`gnome_50` means `v4_22` + `gio/v2_88`. `v4_24` and `v1_10` exist but would drop Fedora 44. CI must build on 44 and 45.

**Plain gtk4-rs subclassing, not relm4.** The Gantt, cards and list models need subclassing anyway. relm4 0.11.0 is [active](https://github.com/Relm4/Relm4), but adds a macro DSL and its own runtime, and has no GNOME 51 feature yet.

**Blueprint for windows, pages and dialogs; Rust for list cells and canvases.** Fractal, a large gtk4-rs app, is [built this way](https://gitlab.gnome.org/World/fractal). Measured with blueprint-compiler 0.22.2:

- A misspelt property fails `cargo build`, with line number and suggestion.
- Editing only the `.blp` triggers a rebuild.
- A wrong `#[template_child]` name still compiles and is only a runtime `CRITICAL`, so every template needs an instantiation test.
- In 0.11.5, `file = "..."` resolves from the crate root. The git docs describe newer, file-relative behaviour.

**Action: add `blueprint-compiler` to `dev/Containerfile`.**

## 2. Async and crate boundaries

GLib's main context runs the UI. One Tokio runtime (2 workers) on its own threads runs HTTP and sync, because reqwest needs Tokio. Bridge with `async-channel` 2.5.0, received in `glib::spawn_future_local`, the [gtk-rs book pattern](https://gtk-rs.org/gtk4-rs/git/book/main_event_loop.html).

- UI → service: bounded channel of command enums.
- Service → UI: small coalesced events ("these task ids changed"), never row payloads. The UI re-queries SQLite off-thread and splices once.

| Crate | Contents | Links GTK |
|---|---|---|
| `model` | types, dates, scheduling rules | no |
| `api` | Wrike HTTP client | no |
| `store` | SQLite, migrations, search, edit queue | no |
| `sync` | polling, conflict rules, queue replay | no |
| `layout` | Gantt/board geometry, hit testing | no |
| `richtext` | HTML ↔ document tree | no |
| `ui` | widgets, list models | yes |
| `app` | wiring, D-Bus, actions | yes |

Six of eight crates test without a display. Land the traits and event enums in `model` first.

## 3. HTTP

**reqwest 0.13.5** with `default-features = false, features = ["rustls", "http2", "json", "gzip"]`. On Linux its rustls verifier [uses the system CA bundle](https://github.com/rustls/rustls-platform-verifier), so corporate CAs work. It built in the container with only gcc.

Wrike returns 429 above [400 requests/minute per IP or token](https://developers.wrike.com/docs/errors-api-reference-v4). Use `governor` 0.10.4 at about 300/minute, at most 4 concurrent requests, and `backon` 1.7.1 for jittered backoff on 429, 5xx and connection errors. Never blindly retry a create after a timeout: check whether it landed first.

## 4. SQLite

**rusqlite 0.44.0 with `bundled`** (SQLite 3.55.0, FTS5 enabled).

Why bundled: the [WAL-reset bug](https://www.sqlite.org/wal.html), a rare corruption race between connections, affects versions through 3.51.2. Fedora 44 ships 3.51.2, and its [spec](https://src.fedoraproject.org/rpms/sqlite/blob/f44/f/sqlite.spec) carries CVE patches but not that fix. The cost: we must ship SQLite security updates.

**Migrations: our own small runner on `PRAGMA user_version`.** `rusqlite_migration` 2.9.0 requires rusqlite 0.43 and `refinery` 0.10.0 at most 0.40, so either would hold rusqlite back.

**Connections:** one writer thread owns the only read-write connection. Two to four read-only connections serve queries off the main thread. No pool crate.

```sql
PRAGMA journal_mode=WAL;   PRAGMA foreign_keys=ON;
PRAGMA busy_timeout=5000;  PRAGMA temp_store=MEMORY;
PRAGMA cache_size=-16000;  PRAGMA optimize=0x10002;  -- then plain optimize daily
```

Use `synchronous=NORMAL` for sync batches but **`FULL` for edit-queue commits**: in WAL mode, NORMAL can lose the latest commits on power failure. Server data can be refetched; user edits can't. Set it outside transactions, and start writes with `BEGIN IMMEDIATE`.

Search: [FTS5](https://www.sqlite.org/fts5.html) external-content table with the `trigram` tokenizer for substring matches; use `LIKE` below three characters.

## 5. Performance

**Lists.** GtkListView caps live rows at a [hard-coded 200](https://gitlab.gnome.org/GNOME/gtk/-/issues/7824). Measured: an 8-column ColumnView created 1,640 cells (205 rows × 8) with both 5,000 and 100,000 rows. Row count is cheap; columns and cell complexity are not.

- Use `gtk::Inscription` for text cells. Create in `setup`, only assign in `bind`, disconnect in `unbind`.
- Sort and filter in SQL. Expose a custom `GListModel` over an id vector that builds row objects lazily.
- No per-cell tooltips: they [hurt scrolling](https://gitlab.gnome.org/GNOME/gtk/-/issues/5954).
- Each kanban column is its own ListView, so ten columns may hold about 2,000 cards. Make each card one custom-drawn widget.
- Fallback if ColumnView misses the frame budget on real hardware: draw the table with the Gantt canvas.

**Gantt.** One scrollable custom widget that draws only visible rows, using `append_color`, rounded clips, `append_layout` and `GskPath` strokes. Avoid `append_cairo`, which rasterises on the CPU. GTK [caches each widget's render node](https://docs.gtk.org/gtk4/drawing-model.html) until `queue_draw()`, so put hover, drag and the today line in separate overlay widgets. Cache `pango::Layout`s by text, width and font; clear them on font or scale changes.

**360 Hz** allows 2.78 ms per frame. Draw only on change, run tick callbacks only during animation, and animate by frame time rather than frame count. GTK 4.24 [reworked the frame clock](https://gitlab.gnome.org/GNOME/gtk/-/blob/main/NEWS) to drop fewer frames, so expect Fedora 44 to be less smooth.

**Startup.** Open the database and run the first query on a worker while GTK initialises. Embed resources, build pages on first use, and start sync after the first frame.

**Renderer: don't set `GSK_RENDERER` in the app.** On Wayland GTK tries Vulkan, then GL, then Cairo. Document `GSK_RENDERER=gl` as a user workaround (`ngl` now only warns). Open issues:

- The NVIDIA Vulkan driver [wakes the discrete GPU](https://gitlab.gnome.org/GNOME/gtk/-/issues/6689) at startup and exit on hybrid machines. This could affect the target machine; measure launch time under both renderers.
- [Vulkan crash inside the NVIDIA driver](https://gitlab.gnome.org/GNOME/gtk/-/issues/8364), reported on Fedora 44.
- GPU renderers [clip the top pixel row of glyphs](https://gitlab.gnome.org/GNOME/gtk/-/issues/8395) at some sizes.

**niri:**

- Dead keys and Compose need an input method or [`GTK_IM_MODULE=simple`](https://niri-wm.github.io/niri/Application-Issues.html).
- Fractional scaling can show a [thin line at window edges](https://github.com/niri-wm/niri/issues/4646), which niri attributes to GTK.
- Tiling can produce any width, so use `AdwBreakpoint` and test narrow sizes.

## 6. Secrets

**oo7 0.7.3** (needs Rust 1.95). Unsandboxed, it [uses the D-Bus Secret Service](https://docs.rs/oo7/0.7.3/oo7/); in Flatpak it uses an encrypted file keyed through the portal. gnome-keyring works outside GNOME, but stays locked unless the login manager unlocks it, so call `unlock()` and expect a prompt.

If no service exists or the user cancels, keep the token in memory for the session and show a banner. Never write it to disk in plain text.

## 7. Headless testing

**Weston headless + in-process Cairo render.** GTK can't initialise without a display (measured). `mutter --headless`, [used by GTK's CI](https://gitlab.gnome.org/GNOME/gtk/-/blob/gtk-4-24/.gitlab-ci/run-tests.sh), also works, but Weston is already in the image.

```sh
export XDG_RUNTIME_DIR=$(mktemp -d) GSK_RENDERER=cairo GTK_A11Y=none \
  GDK_DEBUG=no-portals,default-settings ADW_DEBUG_COLOR_SCHEME=prefer-light TZ=UTC LANG=C.UTF-8
weston --backend=headless --renderer=pixman --socket=wl-test &
WAYLAND_DISPLAY=wl-test dbus-run-session cargo nextest run
```

Screenshots: `WidgetPaintable` → `Snapshot` → node → `CairoRenderer::render_texture` → PNG. Measured:

- Byte-identical PNGs across repeated runs and between Weston and Mutter.
- Rendering the node through Cairo gave the same PNG even when the window used GL or Vulkan. Direct GL and Vulkan output differed slightly, so never use it for golden images.
- cage forced the window to its own output size. Don't use it.

Pin fonts through the image, disable animations and inject the clock.

**cargo-nextest 0.9.154** runs [each test in its own process](https://nexte.st/docs/design/why-process-per-test/), which avoids GTK's one-thread rule. It isn't in Fedora; install a pinned binary. Use `insta` 1.49.0 for text snapshots (geometry, rich text, sync plans), `wiremock` 0.6.5 for HTTP and `proptest` 1.12.0 for scheduling, queue replay and rich-text round trips.

In GitHub Actions, run the same image as a job container. That is not yet tested.

## 8. Build speed

- **One target dir per worktree; share `CARGO_HOME` and sccache.** Cargo [locks the build directory](https://doc.rust-lang.org/cargo/reference/build-cache.html), so a shared one makes agents queue.
- **sccache with [`SCCACHE_BASEDIRS`](https://github.com/mozilla/sccache#normalizing-paths-with-sccache_basedirs)** listing each worktree root. Measured with Fedora's 0.20.1: a second checkout got 553/553 cacheable hits, and the dependency build took 10 s instead of 60 s. Binaries and proc macros aren't cached. Don't set `CARGO_INCREMENTAL=1`; sccache rejects it.
- **mold** (packaged for 44 and 45). wild 0.11.0 isn't in Fedora.
- Dev profile: `debug = "line-tables-only"`; dependencies at `opt-level = 2, debug = false`. Release: thin LTO, one codegen unit.
- The container has Rust 1.100.1 and the host 1.99.0. Cargo 1.100 changed the build-directory layout, so never share a target dir between them. Minimum supported Rust is 1.95, set by oo7.

## 9. Packaging

**RPM spec with a vendored tarball, built in COPR for 44 and 45.** Follow Fedora's [vendoring rules](https://docs.fedoraproject.org/en-US/packaging-guidelines/Rust/): `%cargo_prep -v vendor`, `%cargo_vendor_manifest`, and declare bundled crates and SQLite. Fedora proper discourages vendoring, so this targets COPR only.

Flatpak can follow: the GNOME 50 runtime matches our floor.

- Use one reverse-DNS app id for the desktop file, icon, metainfo, D-Bus service and `GApplication`. niri window rules match on it.
- Set `DBusActivatable=true` and ship the service file. Run `desktop-file-validate` and `appstreamcli validate` in CI.
- Send notifications with `GNotification` and `app.` actions. Outside GNOME and sandboxes, GIO [falls back to the freedesktop service](https://gitlab.gnome.org/GNOME/glib/-/blob/glib-2-90/gio/gfdonotificationbackend.c), which handles clicks inside our process, so they do nothing once the app exits. niri also needs a separate notification daemon.

## 10. Errors, logging, rich text

`thiserror` 2.0.21 in libraries, `anyhow` 1.0.105 only in `app`. `tracing` 0.1.45 with `tracing-subscriber` 0.3.24 to stderr, plus `tracing-journald` 0.3.2. Never log tokens, bodies or task titles above `trace`.

**Rich text:** parse with `scraper` 0.29.0 (html5ever) into our own small document tree, keeping only known tags. Render each block as a `gtk::Label` with escaped Pango markup, and lists, quotes and code as widgets, [as Fractal does](https://gitlab.gnome.org/World/fractal/-/blob/main/src/session_view/room_history/message_row/text/widgets.rs).

**Editing:** `GtkTextView` with tags mapped to the tree. If the source contains anything the tree can't represent, make it read-only with "Open in Wrike" rather than silently losing content.

**Gap:** the proof-of-concept cache holds almost no HTML. Sample real descriptions and comments before fixing the tag list.

## Decision table

| Concern | Choice | Version | Why | Rejected |
|---|---|---|---|---|
| Toolkit | gtk4-rs, libadwaita-rs | 0.11.5, 0.9.2 | Fedora 44+; custom widgets | relm4 |
| UI files | Blueprint + Rust cells | 0.22 | compile-time checks | XML, code-only |
| Async | GLib + Tokio + async-channel | 1.55.0, 2.5.0 | UI never blocks | single runtime |
| HTTP | reqwest, rustls | 0.13.5 | async, system CAs | ureq (blocking), hyper (low-level) |
| Limits | governor, backon | 0.10.4, 1.7.1 | 400/min cap | reqwest-retry |
| Database | rusqlite `bundled` | 0.44.0 | WAL fix on Fedora 44 | sqlx (needless async layer), system lib |
| Migrations | own `user_version` runner | – | no version lock | rusqlite_migration, refinery |
| Drawing | GSK render nodes | – | GPU, cached | Cairo |
| Secrets | oo7 | 0.7.3 | host and Flatpak | libsecret, secret-service |
| Test display | Weston headless | 15.0.2 | deterministic (measured) | cage, Xvfb |
| Test tools | nextest, insta, wiremock, proptest | 0.9.154, 1.49.0, 0.6.5, 1.12.0 | process per test | `cargo test` |
| Build | mold, sccache | 2.41, 0.20.1 | fast new worktrees | wild, shared target |
| Package | vendored spec in COPR | – | offline, standard | cargo-generate-rpm |
| Rich text | scraper + own tree | 0.29.0 | native, testable | WebKitGTK (heavy, browser attack surface) |
| Dates | jiff | 1.1.1 | time zones; rusqlite support | chrono |

## Lints and rules

Clippy `disallowed-methods`:

- `reqwest::blocking`, `std::thread::sleep`, `MainContext::block_on`
- `Snapshot::append_cairo` in `ui`
- direct clock reads outside the clock module

CI checks:

- Only `ui` and `app` may depend on GTK.
- Run GTK tests with `G_DEBUG=fatal-criticals`; instantiate every template.
- Build on Fedora 44 and 45; run `cargo deny`.

Doc rules:

- No SQL, file or network I/O on the main thread.
- No `unwrap` or `expect` in GTK callbacks: a panic there aborts the process (measured).
- Never hold a `RefCell` borrow across `.await` or a signal-emitting GTK call.
- Use weak references in closures stored on widgets.
- Keep state in models, never in recycled cells.
- Escape all text before Pango markup; allow only `https`, `http` and `mailto` links.
- Commit edits to the queue before showing them as saved.
