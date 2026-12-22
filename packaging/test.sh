#!/usr/bin/env bash
# Runs in a fresh Fedora container, started by packaging/build.sh, with the RPMs in /rpms.
# Lines that start with "== " are the results.
set -euo pipefail
id=io.github.stowersjoshua.Shrike
main="$(ls /rpms/shrike-[0-9]*.x86_64.rpm)"
say() { echo "== Fedora $(rpm -E %fedora): $*"; }
fail() { say "FAILED: $*"; exit 1; }
size() { numfmt --to=iec --suffix=B "$1"; }
# Runs a test named like those of the crates. From these lines, build.sh makes packaging/passed.
prove() { "$1"; say "passed $1"; }

echo keepcache=1 >>/etc/dnf/dnf.conf

# Installing, as a user would: only the package and what it asks for.
cap_package__rpm_installs_with_what_it_needs() {
  rpm -qa --qf '%{NAME}\n' | sort >/tmp/before
  dnf -y install "$main"
  rpm -qa --qf '%{NAME}\n' | sort | comm -13 /tmp/before - >/rpms/installed.txt
  added="$(xargs rpm -q --qf '%{SIZE}\n' </rpms/installed.txt | awk '{ sum += $1 } END { printf "%d", sum }')"
  say "installed with $(($(wc -l </rpms/installed.txt) - 1)) other packages, $(size "$added") together; a desktop has most of them"
  say "package $(size "$(stat -c %s "$main")"), program $(size "$(stat -c %s /usr/bin/shrike)")"
  say "requires $(rpm -q --requires shrike | grep -v '^rpmlib\|^rtld\|GLIBC\|GCC_\|LIBC' | sort -u | tr '\n' ' ')"
  shrike --version
}
prove cap_package__rpm_installs_with_what_it_needs

# The licenses of all crates must be in the package's own field. A new dependency can bring a new one.
licenses() { tr -s ' ()' '\n' | grep -vxE 'AND|OR|WITH|' | sort -u; }
rpm -q --qf '%{LICENSE}\n' shrike | licenses >/tmp/named
sed 's/: .*//' /usr/share/licenses/shrike/LICENSE.dependencies | licenses >/tmp/used
missing="$(comm -13 /tmp/named /tmp/used | tr '\n' ' ')"
[[ -z "$missing" ]] || fail "License in the spec lacks $missing"
say "licenses: $(wc -l </tmp/named) named, none of $(wc -l </tmp/used) used is missing"

# Checking.
dnf -y --setopt=install_weak_deps=False install rpmlint desktop-file-utils appstream \
  cage wlr-randr grim dbus-daemon python3-gobject procps-ng ImageMagick \
  adwaita-sans-fonts google-noto-color-emoji-fonts
desktop-file-validate "/usr/share/applications/$id.desktop" && say "desktop-file-validate: passed"
appstreamcli validate --no-net "/usr/share/metainfo/$id.metainfo.xml" && say "appstreamcli validate: passed"
rpmlint -c /packaging/rpmlint.toml /rpms/*.rpm | tee /tmp/rpmlint || fail "rpmlint"
say "rpmlint: $(tail -n 1 /tmp/rpmlint | sed 's/^=* *//; s/ *=*$//')"

# Starting, as a user without a graphics card.
useradd tester
cat >/tmp/display <<'SH'
#!/usr/bin/env bash
# Runs a command in a compositor without a screen: display <seconds> <command>...
XDG_RUNTIME_DIR="$(mktemp -d)"
export XDG_RUNTIME_DIR WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1
export GDK_BACKEND=wayland GSETTINGS_BACKEND=memory GDK_DEBUG=no-portals LANG=C.UTF-8
seconds="$1"; shift
timeout "$seconds" dbus-run-session -- cage -- "$@"
SH
chmod 755 /tmp/display
display() { runuser -u tester -- /tmp/display "$@" 2>&1; }

cat >/tmp/launcher.py <<'PY'
import sys, gi
gi.require_version("Gtk", "4.0")
from gi.repository import Gdk, Gio, Gtk
name = sys.argv[1]
Gtk.init()
found = [app for app in Gio.AppInfo.get_all() if app.get_id() == name + ".desktop"]
assert found and found[0].should_show(), "not in the list of applications"
icons = Gtk.IconTheme.get_for_display(Gdk.Display.get_default())
for icon in (found[0].get_icon().to_string(), name + "-symbolic"):
    path = icons.lookup_icon(icon, None, 64, 1, Gtk.TextDirection.NONE, 0).get_file().get_path()
    assert name in path, "no icon " + icon
    print("icon", path)
print("LISTED", found[0].get_name())
PY
cap_package__rpm_is_in_the_launcher_with_its_icons() {
  display 20 python3 /tmp/launcher.py "$id" | tee /tmp/launcher.log || true
  grep -q LISTED /tmp/launcher.log || fail "a launcher does not find it"
  # Bars and launchers made with Qt draw the icon without these, which leaves a gray block.
  if grep -lE '<(clipPath|mask|filter|style|use)|clip-path' /usr/share/icons/hicolor/*/apps/"$id"*.svg; then
    fail "Qt cannot draw this icon"
  fi
  say "listed for launchers as '$(sed -n 's/^LISTED //p' /tmp/launcher.log)', with both icons"
}
prove cap_package__rpm_is_in_the_launcher_with_its_icons

# The log also shows warnings of the toolkit; these mean that something is missing or broken.
broken() { grep -E 'CRITICAL|panicked|error while loading|cannot open shared object' "$1"; }
cap_package__rpm_starts_from_the_launcher() {
  display 15 sh -c "gtk4-launch $id; sleep 3; pgrep -x shrike && echo RUNNING" >/tmp/launch.log || true
  if broken /tmp/launch.log || ! grep -q RUNNING /tmp/launch.log; then
    cat /tmp/launch.log
    fail "starting it from the desktop file"
  fi
  say "starts from the desktop file"
}
prove cap_package__rpm_starts_from_the_launcher

cat >/tmp/picture <<'SH'
#!/usr/bin/env bash
wlr-randr --output HEADLESS-1 --custom-mode 1440x900
shrike --demo &
sleep 4
grim /tmp/picture.png
kill %1
SH
chmod 755 /tmp/picture
display 30 /tmp/picture >/tmp/picture.log || true
if broken /tmp/picture.log; then fail "starting the demo"; fi
[[ -s /tmp/picture.png ]] || { cat /tmp/picture.log; fail "no picture"; }
# An empty window has only a few colors.
colors="$(magick /tmp/picture.png -format %k info:)"
((colors > 200)) || fail "the window is empty ($colors colors)"
cp /tmp/picture.png /rpms/screenshot.png
say "the demo shows its window: screenshot.png"

# Ten starts, with everything in the disk cache. The library logs as `app`, not as the program.
export RUST_LOG=app=debug GSK_RENDERER=cairo
for _ in $(seq 10); do
  display 10 shrike --demo | { grep -m 1 'first frame'; pkill -x shrike; } |
    sed 's/\x1b\[[0-9;]*m//g; s/.*ms=//' || true
done | sort -n >/tmp/times
[[ "$(wc -l </tmp/times)" == 10 ]] || fail "$(wc -l </tmp/times) of 10 starts drew a frame"
say "first frame after $(sed -n 5p /tmp/times) ms (median of 10, $(sed -n 1p /tmp/times) to $(sed -n 10p /tmp/times)), drawn by the processor"

# Uninstalling.
rpm -ql shrike >/tmp/files
dnf -y remove shrike
# Folders of build ids are shared with other packages.
while read -r path; do
  [[ ! -e "$path" || "$path" == /usr/lib/.build-id* ]] || fail "left behind: $path"
done </tmp/files
say "uninstalled without leaving files"
chown --reference=/rpms /rpms/*
