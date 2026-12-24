# Shrike

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/banner-dark.jpg">
  <img alt="A small shrike on three bars of a timeline, and the name Shrike" src="docs/brand/banner-light.jpg">
</picture>

A fast, native Linux client for Wrike, with a local cache. It is unofficial: not made, supported or
endorsed by Wrike.

A shrike is a small, quick bird that pins what it catches to a thorn, to find it there later. This
one does that with your tasks.

![A plan as a timeline, with the details of a task](docs/screenshots/gantt-dark.png)

It is young, but it has been used with the real Wrike and works well there. Its tests run against a
simulated Wrike that makes every kind of trouble.
`shrike --demo` shows everything with invented data and sends nothing.

## Install

Shrike needs a current Fedora, 44 or 45, on a PC (x86_64) with Wayland:

```sh
sudo dnf copr enable elevate-systems/shrike
sudo dnf install shrike
```

New versions then come with `dnf upgrade`, and a bar in the window tells when there is one. For that,
Shrike asks GitHub at the start and every 12 hours, without sending anything about you; the
preferences can switch it off. If you installed a package by hand before, enable the
repository and run `sudo dnf upgrade shrike` instead of `install`, which would keep the old version;
your data stays. The packages are also on the
[releases page](https://github.com/stowersjoshua/shrike/releases), for installing one by hand.

To build the last commit instead, the computer needs only git, and podman or docker:

```sh
packaging/build.sh 45                                       # 44, or nothing for both
sudo dnf install ./target/packaging/45/shrike-0*.x86_64.rpm
```

This builds in a clean container without a network, then installs and starts the package in a fresh
one. For a version tag, the workflow `release` does the same on GitHub and attaches the packages to a
draft release. The owner publishes it with `gh release edit <tag> --draft=false --prerelease=false --latest=false`.
`dev/copr <tag>` then hands that version to COPR and marks it as the latest release when it can be
installed, which is what Shrike announces. The first paragraph of the release notes is shown there.

## First start

Open **Shrike** from the launcher, or run `shrike --demo`. The demo sends and saves nothing.
If the window does not appear or looks broken, try `GSK_RENDERER=gl shrike`.

## Colors from the wallpaper

The window follows the system's light or dark style and accent color. For a palette made by
[matugen](https://github.com/InioX/matugen), add the installed template to its configuration and run
matugen once:

```sh
cat /usr/share/shrike/matugen/config.toml >> ~/.config/matugen/config.toml
```

Open windows change at once. Any other CSS file with libadwaita's color variables works too, as
`~/.config/shrike/theme.css`; without it you get the system's colors again.

## Spelling

Titles, descriptions and comments are checked with the dictionaries of the system, for the languages
of the desktop. Nothing is sent for it. If the one for your language is missing, the preferences say
which package has it. Words you add are kept in `~/.config/enchant`, which GNOME programs share.

## Agents

Programs that speak [MCP](https://modelcontextprotocol.io), such as Claude Code, can work with your
tasks through Shrike while it is open. They ask the local copy, so answers come at once, also offline,
and with all custom fields, links, comments and files.

Nobody gets in by themselves: add each agent in the preferences, under **Agents**. You get a key, and a
command for Claude Code or settings for other programs. For each agent you choose

- what it sees: everything or some folders, all tasks or only yours, and whether descriptions,
  comments, files and custom fields are part of it;
- what it changes: thirteen kinds of changes, from dates to deleting, each never, after asking you, or
  at once;
- where, and how much in an hour.

At first an agent only reads. When it has to ask, Shrike shows what will change, and does nothing until
you allow it. The preferences list what agents have changed, and take each change back as a whole. What
an agent reads can go to the company that runs its AI, and the names of people, statuses and custom
fields are visible to every agent.

If things are broken beyond that, there are **snapshots**: copies of the tasks on this computer. Shrike
takes one before an agent's first change of a day, and you can take one in the preferences at any time.
Then tell an agent something like "things are broken, put them back from the snapshot of this morning". It
can look into the snapshot, compare it with the current data, and put back fields, places, links and
deleted tasks, as ordinary changes within its limits. Comments, files and the manual order are not
brought back, and tasks that have left Wrike's recycle bin have to be made anew.

To try it without your own data, run `shrike --demo` and add the agent there.

## Shortcuts

| Keys | |
|---|---|
| Ctrl+K | Go to or do anything |
| Ctrl+N, Ctrl+Shift+N | New task, new subtask |
| Ctrl+Alt+N | New folder |
| F2, Delete in the sidebar | Rename or delete a folder |
| Ctrl+F, Ctrl+Shift+F | Filter this view, search descriptions and comments |
| S, A | Set the status, assign people |
| Ctrl+Z, Ctrl+Shift+Z | Undo, redo |
| Alt+Left, Alt+Right, Alt+Up | Back, forward, the folder above |
| F9, Shift+F9, F6 | Detail pane, sidebar, next pane |
| Ctrl+F9, Shift+Alt+←/→ | Fill the window with the task, move the border of its pane |
| Menu, Shift+F10 | Corrections for the marked word at the cursor |
| Left, Right, Escape | In a file: previous file, next file, close it |
| +, -, 0 | In a picture: larger, smaller, all of it or its real size |
| Ctrl+O, Ctrl+S | In a file: open with another application, save as |
| Ctrl+? | All shortcuts of the current view |

## Where data lives

| | |
|---|---|
| `~/.config/shrike/` | `theme.css`, if you or matugen made one |
| `~/.local/share/shrike/` | Tasks, their snapshots, edits that were not sent yet, pictures you pasted, and what agents may do |
| `~/.cache/shrike/` | Downloaded files; they can be deleted at any time, also in the preferences |
| `~/.local/state/shrike/` | The log |

Other programs of your account can read these files, so encrypt the disk. The limits for agents hold
back one that errs, not a program that wants to do harm.

## Uninstall

```sh
sudo dnf remove shrike
# Your data too, with edits that were not sent yet:
rm -rf ~/.local/share/shrike ~/.config/shrike ~/.cache/shrike ~/.local/state/shrike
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
