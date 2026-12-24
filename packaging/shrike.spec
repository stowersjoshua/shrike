# Builds without a network: all crates are in the second source. packaging/build.sh makes both
# sources and the source package, which COPR accepts as it is.

# packaging/build.sh defines `snapshot` above this line, unless the commit has the version's tag.

# There is no %%changelog to take it from.
%global source_date_epoch_from_changelog 0
%global app_id io.github.stowersjoshua.Shrike

Name:           shrike
Version:        0.4.1%{?snapshot:~%{snapshot}}
Release:        1%{?dist}
Summary:        Unofficial desktop client for Wrike

# The program is MIT. The rest is for what is compiled into it: the crates, which
# LICENSE.dependencies lists, and SQLite, which is in the public domain.
License:        %{shrink:
    MIT AND
    (MIT OR Apache-2.0) AND
    (0BSD OR MIT OR Apache-2.0) AND
    (Apache-2.0 OR ISC) AND
    (Apache-2.0 OR ISC OR MIT) AND
    (Apache-2.0 OR ISC OR MIT-0) AND
    (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT) AND
    (MIT OR Apache-2.0 OR LGPL-2.1-or-later) AND
    (MIT OR Zlib OR Apache-2.0) AND
    (Unlicense OR MIT) AND
    Apache-2.0 AND
    BSD-3-Clause AND
    CDLA-Permissive-2.0 AND
    ISC AND
    MPL-2.0 AND
    Unicode-3.0 AND
    Zlib AND
    LicenseRef-Fedora-Public-Domain
    }
URL:            https://github.com/stowersjoshua/shrike
Source0:        %{name}-%{version}.tar.xz
Source1:        %{name}-%{version}-vendor.tar.xz

# Only these are built and tested.
ExclusiveArch:  x86_64

BuildRequires:  cargo-rpm-macros >= 26
BuildRequires:  rust >= 1.95
BuildRequires:  gcc
BuildRequires:  glib2-devel
BuildRequires:  pkgconfig(gtk4) >= 4.22
BuildRequires:  pkgconfig(libadwaita-1) >= 1.9
BuildRequires:  desktop-file-utils
BuildRequires:  appstream

# The folders of the icons belong to it.
Requires:       hicolor-icon-theme
# To check the spelling. For other languages, the preferences name the package.
Recommends:     hunspell-en-US

# Compiled from the libsqlite3-sys crate, because Fedora 44's SQLite lacks a fix for a rare
# corruption bug. %%check compares the number.
%global sqlite_version 3.55.0
Provides:       bundled(sqlite) = %{sqlite_version}

%description
An unofficial client for Wrike. It is not made, supported or endorsed by Wrike.

Tasks are kept on your computer, so tables, boards, timelines and calendars open
at once and work offline. What you change shows immediately and is sent when
there is a connection.

%prep
%autosetup -a1
%cargo_prep -v vendor

%build
# On top of the release profile. Measured on Fedora 45: "fat" makes the program 8 % smaller than
# "thin" and the build half as long again. No option changed the 0.2 s to the first frame. "s"
# would save another 16 % but slow down drawing, and panic = "abort" 14 %, but then a bug in one
# background thread ends the program.
export CARGO_PROFILE_RPM_LTO=fat
%cargo_build -- --package app --bin %{name}
%cargo_vendor_manifest
# Of the program only, not of the tools in the workspace.
(cd crates/app && %{cargo_license}) > LICENSE.dependencies

%install
install -Dpm0755 target/rpm/%{name} %{buildroot}%{_bindir}/%{name}
install -Dpm0644 data/%{app_id}.desktop -t %{buildroot}%{_datadir}/applications/
install -Dpm0644 data/%{app_id}.metainfo.xml -t %{buildroot}%{_metainfodir}/
install -Dpm0644 data/icons/hicolor/scalable/apps/%{app_id}.svg -t %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/
install -Dpm0644 data/icons/hicolor/symbolic/apps/%{app_id}-symbolic.svg -t %{buildroot}%{_datadir}/icons/hicolor/symbolic/apps/
install -Dpm0644 data/matugen/* -t %{buildroot}%{_datadir}/%{name}/matugen/

%check
# `cargo xtask check` runs the tests of the program for every change; they need a display and tools
# that are not in Fedora. packaging/test.sh starts the installed package.
desktop-file-validate %{buildroot}%{_datadir}/applications/%{app_id}.desktop
appstreamcli validate --no-net %{buildroot}%{_metainfodir}/%{app_id}.metainfo.xml
grep -qF '#define SQLITE_VERSION        "%{sqlite_version}"' vendor/libsqlite3-sys*/sqlite3/sqlite3.h
%{buildroot}%{_bindir}/%{name} --version

%files
%license LICENSE LICENSE.dependencies cargo-vendor.txt
%doc README.md
%{_bindir}/%{name}
%{_datadir}/applications/%{app_id}.desktop
%{_metainfodir}/%{app_id}.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
%{_datadir}/icons/hicolor/symbolic/apps/%{app_id}-symbolic.svg
%{_datadir}/%{name}/

# No %%changelog: git has the history.
