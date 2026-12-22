# wrike-client

A fast, native Linux client for Wrike, with a local cache.

## Working on it

The host needs git, cargo, gh, and podman or docker. Everything else is in a container image.

```sh
cargo xtask setup                  # once per clone: git hooks and image
./dev/run cargo xtask check        # format, lints and tests for what you changed
cargo xtask help                   # tasks, landing and the other commands
```

Start with [AGENTS.md](AGENTS.md). Decisions are in [docs/adr](docs/adr).
