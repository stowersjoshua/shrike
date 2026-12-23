#!/usr/bin/env bash
# Build the RPM of the last commit in clean containers, install it into fresh ones and test it.
#   packaging/build.sh             Fedora 44 and 45     packaging/build.sh 45      only one
#   packaging/build.sh --no-test   build only           packaging/build.sh --test  test what was built
# Results are in target/packaging/<release>/. The .src.rpm there builds without a network, also in COPR.
# When both releases are built and pass, packaging/passed says so. Commit it: `cargo xtask caps` reads it.
# The host needs only git and podman or docker. CARGO_BUILD_JOBS limits all compilers together.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."
engine="${CONTAINER_ENGINE:-$(command -v podman || command -v docker)}"
build=1 test=1 releases=()
for word in "$@"; do
  case "$word" in
    --no-test) test=;;
    --test) build=;;
    [0-9]*) releases+=("$word");;
    *) sed -n '2,7s/^# //p' "$0" >&2; exit 2;;
  esac
done
[[ ${#releases[@]} -gt 0 ]] || releases=(44 45)
jobs="${CARGO_BUILD_JOBS:-$(nproc)}"
jobs=$(((jobs + ${#releases[@]} - 1) / ${#releases[@]}))
out="$PWD/target/packaging"
cache="${XDG_CACHE_HOME:-$HOME/.cache}/shrike-dev"
image() { echo "shrike-rpm:$1"; }
run() { "$engine" run --rm --init --security-opt label=disable "$@"; }

# The sources: the last commit, and the crates of its lock file.
sources() {
  local version commit snapshot='' name vendor
  version="$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)"
  if ! grep -q "^Version: *$version%" packaging/shrike.spec; then
    echo "what: the spec and Cargo.toml have different versions" >&2
    echo "why:  the package would claim to be another version than the program" >&2
    echo "fix:  set Version in packaging/shrike.spec to $version" >&2
    exit 1
  fi
  [[ -z "$(git status --porcelain)" ]] || echo "note: uncommitted changes are not in the package" >&2
  commit="$(git rev-parse --short=8 HEAD)"
  # Sorts before the version itself, so that the release replaces it.
  [[ $'\n'"$(git tag --points-at HEAD)"$'\n' == *$'\n'"v$version"$'\n'* ]] ||
    snapshot="$(TZ=UTC git show -s --date=format-local:%Y%m%d%H%M%S --format=%cd HEAD).git$commit"
  name="shrike-$version${snapshot:+~$snapshot}"
  rm -rf "$out/sources"
  mkdir -p "$out/sources"
  # Golden images and documents are most of the repository, and no part of the program.
  git archive --prefix="$name/" HEAD ':!tests' ':!docs' | xz -T0 >"$out/sources/$name.tar.xz"
  { [[ -z "$snapshot" ]] || echo "%global snapshot $snapshot"
    git show HEAD:packaging/shrike.spec; } >"$out/sources/shrike.spec"

  vendor="$out/vendor-$(git show HEAD:Cargo.lock | sha256sum | cut -c1-12).tar.xz"
  if [[ ! -e "$vendor" ]]; then
    rm -f "$out"/vendor-*
    # The same input gives the same archive: fixed order, owner and time.
    run -v "$out:/out" "$(image "${releases[0]}")" bash -euc '
      mkdir /tmp/src && tar -xJf "/out/sources/$1.tar.xz" -C /tmp/src --strip-components=1
      cd /tmp/src && cargo vendor --quiet --locked >/dev/null
      tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -c vendor | xz -T0 >/out/vendor.part
      chown --reference=/out /out/vendor.part' - "$name"
    mv "$out/vendor.part" "$vendor"
  fi
  ln "$vendor" "$out/sources/$name-vendor.tar.xz"
}

# --network none proves that the build needs nothing but the sources.
rpms() {
  rm -rf "${out:?}/$1"
  mkdir -p "$out/$1"
  run --network none -v "$out/sources:/sources:ro" -v "$out/$1:/out" -e "RPM_BUILD_NCPUS=$jobs" \
    "$(image "$1")" bash -euc '
      useradd builder && install -d -o builder /work
      runuser -u builder -- rpmbuild -ba -D "_topdir /work" -D "_sourcedir /sources" /sources/shrike.spec
      cp /work/SRPMS/*.rpm /work/RPMS/*/*.rpm /out/ && chown --reference=/out /out/*'
}

one() {
  if [[ -n "$build" ]]; then
    rpms "$1" >"$out/build-$1.log" 2>&1 ||
      { tail -n 40 "$out/build-$1.log" >&2; echo "Fedora $1: the build failed, see $out/build-$1.log" >&2; return 1; }
  fi
  if [[ -n "$test" ]]; then
    # Fresh, but for the downloaded packages.
    mkdir -p "$cache/$1/dnf"
    run -v "$out/$1:/rpms" -v "$PWD/packaging:/packaging:ro" -v "$cache/$1/dnf:/var/cache/libdnf5" \
      "registry.fedoraproject.org/fedora:$1" bash /packaging/test.sh >"$out/test-$1.log" 2>&1 ||
      { tail -n 40 "$out/test-$1.log" >&2; echo "Fedora $1: the test failed, see $out/test-$1.log" >&2; return 1; }
    sed -n 's/^== //p' "$out/test-$1.log"
  fi
  ls "$out/$1"/*.rpm
}

# What the record is about. The commit may change while this runs, so it is asked for first.
record="packaging/passed"
tested="$(git ls-tree -r HEAD -- data packaging | grep -v "$record\$")"
[[ -n "$build" && -n "$test" && "${releases[*]}" == "44 45" ]] &&
  git diff --quiet HEAD -- data packaging ":!$record" || tested=''

mkdir -p "$out"
if [[ -n "$build" ]]; then
  pids=()
  # Only this list, so that other changes of the spec do not download everything again.
  mkdir -p "$out/image"
  sed -n 's/^BuildRequires: *//p' packaging/shrike.spec >"$out/image/requires"
  for release in "${releases[@]}"; do
    "$engine" build --build-arg "FEDORA=$release" -t "$(image "$release")" -f packaging/Containerfile \
      "$out/image" >"$out/image-$release.log" 2>&1 &
    pids+=($!)
  done
  for pid in "${pids[@]}"; do
    wait "$pid" || { tail -n 20 "$out"/image-*.log >&2; exit 1; }
  done
  sources
fi
# The last step, the program itself, takes 7 GB for each release.
free="$(awk '/^MemAvailable/ { print int($2 / 1024 / 1024) }' /proc/meminfo)"
pids=() failed=0
for release in "${releases[@]}"; do
  one "$release" & pids+=($!)
  [[ -z "$build" || "$free" -ge $((8 * ${#releases[@]})) ]] || wait "$!" || true
done
for pid in "${pids[@]}"; do wait "$pid" || failed=1; done
if [[ "$failed" == 0 && -n "$tested" ]]; then
  { echo "# Written by packaging/build.sh when the tests in clean containers have passed. Do not edit."
    echo "# It is about these files; after a change to one of them, run it again."
    sed -n 's/^== Fedora \([0-9]*\): passed \(cap_.*\)/\1 \2/p' "$out"/test-{44,45}.log
    echo "$tested"; } >"$record"
  echo "commit $record: it proves to 'cargo xtask caps' that the package was tested"
fi
exit "$failed"
