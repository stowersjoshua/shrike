# Sourced by the hooks: defines `xtask`, which runs an up-to-date build of the tool.
# `cargo run` would be simpler, but it takes longer than the hook itself.
xtask() {
  bin=target/debug/xtask
  if [ ! -x "$bin" ] || [ -n "$(find xtask/src xtask/Cargo.toml -newer "$bin" 2>/dev/null | head -n 1)" ]; then
    if ! cargo build --quiet --package xtask; then
      echo "what: the git hooks could not build xtask" >&2
      echo "why:  it checks messages and files before they are committed" >&2
      echo "fix:  correct the error above; on the host only cargo and a C linker are needed" >&2
      exit 1
    fi
    # Cargo leaves the file alone if nothing relevant changed; do not ask again next time.
    touch "$bin"
  fi
  "$bin" "$@"
}
