# Wrike Client

A fast, native Linux client for Wrike, with a local cache. It is unofficial: not made, supported or
endorsed by Wrike.

![A plan as a timeline, with the details of a task](docs/screenshots/gantt-dark.png)

It cannot sign in yet. `wrike-client --demo` shows everything with invented data.

## Install

There is no download yet. Build the package for Fedora 44 or 45; the computer needs only git, and
podman or docker:

```sh
packaging/build.sh 45                                       # 44, or nothing for both
sudo dnf install ./target/packaging/45/wrike-client-0*.x86_64.rpm
```

This builds the last commit in a clean container without a network, then installs and starts it in a
fresh one. The `.src.rpm` beside the package builds in COPR as it is. The workflow `release` does the
same on GitHub and attaches the packages to a private draft release.

## First start

Open **Wrike Client** from the launcher, or run `wrike-client --demo`. The demo sends and saves nothing.
If the window does not appear or looks broken, try `GSK_RENDERER=gl wrike-client`.

## Colors from the wallpaper

The window follows the system's light or dark style and accent color. For a palette made by
[matugen](https://github.com/InioX/matugen), add the installed template to its configuration and run
matugen once:

```sh
cat /usr/share/wrike-client/matugen/config.toml >> ~/.config/matugen/config.toml
```

Open windows change at once. Any other CSS file with libadwaita's color variables works too, as
`~/.config/wrike-client/theme.css`; without it you get the system's colors again.

## Shortcuts

| Keys | |
|---|---|
| Ctrl+K | Go to or do anything |
| Ctrl+N, Ctrl+Shift+N | New task, new subtask |
| Ctrl+F, Ctrl+Shift+F | Filter this view, search descriptions and comments |
| S, A | Set the status, assign people |
| Ctrl+Z, Ctrl+Shift+Z | Undo, redo |
| Alt+Left, Alt+Right, Alt+Up | Back, forward, the folder above |
| F9, Shift+F9, F6 | Detail pane, sidebar, next pane |
| Ctrl+? | All shortcuts of the current view |

## Where data lives

| | |
|---|---|
| `~/.config/wrike-client/` | `theme.css`, if you or matugen made one |
| `~/.local/share/wrike-client/` | Tasks, edits that were not sent yet, and pictures you pasted |
| `~/.cache/wrike-client/` | Downloaded files; they can be deleted at any time |
| `~/.local/state/wrike-client/` | The log |

Other programs of your account can read these files, so encrypt the disk.

## Uninstall

```sh
sudo dnf remove wrike-client
# Your data too, with edits that were not sent yet:
rm -rf ~/.local/share/wrike-client ~/.config/wrike-client ~/.cache/wrike-client ~/.local/state/wrike-client
```

## Working on it

The host needs git, cargo, gh, and podman or docker. Everything else is in a container image.

```sh
cargo xtask setup                  # once per clone: git hooks and image
./dev/run cargo xtask check        # format, lints and tests for what you changed
cargo xtask help                   # tasks, landing and the other commands
```

Start with [AGENTS.md](AGENTS.md). Decisions are in [docs/adr](docs/adr).

## License

[MIT](LICENSE). The package also names the licenses of the libraries that are compiled into it.
