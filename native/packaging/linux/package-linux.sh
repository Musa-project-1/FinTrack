#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "Usage: $0 <binary_path> <version> <out_dir>" >&2
  exit 1
fi

BINARY_PATH="$1"
VERSION="$2"
OUT_DIR="$3"

if [[ ! -f "$BINARY_PATH" ]]; then
  echo "Error: binary not found: $BINARY_PATH" >&2
  exit 1
fi

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
DESKTOP_FILE="${SCRIPT_DIR}/finkas.desktop"
ICON_FILE="${SCRIPT_DIR}/../../crates/finkas-app/assets/finkas-icon.png"

if [[ ! -f "$DESKTOP_FILE" ]]; then
  echo "Error: desktop file not found: $DESKTOP_FILE" >&2
  exit 1
fi

if [[ ! -f "$ICON_FILE" ]]; then
  echo "Error: icon file not found: $ICON_FILE" >&2
  exit 1
fi

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd -- "$OUT_DIR" && pwd)"
WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

# ── 1. Debian package (.deb) ──────────────────────────────────────────────────
DEB_ROOT="${WORK_DIR}/deb"
mkdir -p \
  "${DEB_ROOT}/DEBIAN" \
  "${DEB_ROOT}/usr/bin" \
  "${DEB_ROOT}/usr/share/applications" \
  "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps"

install -m 0755 "$BINARY_PATH" "${DEB_ROOT}/usr/bin/finkas"
install -m 0644 "$DESKTOP_FILE" "${DEB_ROOT}/usr/share/applications/finkas.desktop"
install -m 0644 "$ICON_FILE" "${DEB_ROOT}/usr/share/icons/hicolor/256x256/apps/finkas.png"

INSTALLED_KB="$(du -sk "${DEB_ROOT}/usr" | awk '{print $1}')"
cat > "${DEB_ROOT}/DEBIAN/control" <<EOF
Package: finkas
Version: ${VERSION}
Section: office
Priority: optional
Architecture: amd64
Installed-Size: ${INSTALLED_KB}
Maintainer: Finkas <noreply@finkas.app>
Depends: libc6, libxkbcommon0, libwayland-client0, libx11-6, libgl1, libfontconfig1, libgtk-3-0t64 | libgtk-3-0, libayatana-appindicator3-1 | libappindicator3-1, libsecret-1-0, libdbus-1-3, libssl3t64 | libssl3
Description: Offline-first organization cash ledger and dues matrix
 Finkas Native v2 is a pure Rust + Slint desktop application for managing
 organization cash flow, member dues, receipts, and offline-first sync.
EOF
chmod 0644 "${DEB_ROOT}/DEBIAN/control"

DEB_OUT="${OUT_DIR}/Finkas_${VERSION}_amd64.deb"
dpkg-deb --build --root-owner-group "$DEB_ROOT" "$DEB_OUT"
echo "Created: $DEB_OUT"

# ── 2. RPM package (.rpm) ─────────────────────────────────────────────────────
RPM_TOP="${WORK_DIR}/rpmbuild"
mkdir -p "${RPM_TOP}"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
cp "$BINARY_PATH" "${RPM_TOP}/SOURCES/finkas"
cp "$DESKTOP_FILE" "${RPM_TOP}/SOURCES/finkas.desktop"
cp "$ICON_FILE" "${RPM_TOP}/SOURCES/finkas.png"

RPM_VERSION="${VERSION//-/.}"
cat > "${RPM_TOP}/SPECS/finkas.spec" <<EOF
%define _build_id_links none
%global debug_package %{nil}
AutoReqProv:    no

Name:           finkas
Version:        ${RPM_VERSION}
Release:        1%{?dist}
Summary:        Offline-first organization cash ledger and dues matrix
License:        MIT
URL:            https://github.com/Musa-project-1/FinTrack
Source0:        finkas
Source1:        finkas.desktop
Source2:        finkas.png

%description
Finkas Native v2 is a pure Rust + Slint desktop application for managing
organization cash flow, member dues, receipts, and offline-first sync.

%install
rm -rf %{buildroot}
mkdir -p %{buildroot}/usr/bin
mkdir -p %{buildroot}/usr/share/applications
mkdir -p %{buildroot}/usr/share/icons/hicolor/256x256/apps
install -m 0755 %{SOURCE0} %{buildroot}/usr/bin/finkas
install -m 0644 %{SOURCE1} %{buildroot}/usr/share/applications/finkas.desktop
install -m 0644 %{SOURCE2} %{buildroot}/usr/share/icons/hicolor/256x256/apps/finkas.png

%files
/usr/bin/finkas
/usr/share/applications/finkas.desktop
/usr/share/icons/hicolor/256x256/apps/finkas.png
EOF

rpmbuild -bb --define "_topdir ${RPM_TOP}" "${RPM_TOP}/SPECS/finkas.spec"
RPM_BUILT="$(find "${RPM_TOP}/RPMS" -type f -name '*.rpm' -print -quit)"
if [[ -z "$RPM_BUILT" ]]; then
  echo "Error: rpmbuild did not produce an RPM file" >&2
  exit 1
fi
RPM_OUT="${OUT_DIR}/Finkas_${VERSION}_x86_64.rpm"
cp "$RPM_BUILT" "$RPM_OUT"
echo "Created: $RPM_OUT"

# ── 3. Portable tarball (.tar.gz) ─────────────────────────────────────────────
TAR_STAGE="${WORK_DIR}/Finkas_${VERSION}_linux-x86_64"
mkdir -p "$TAR_STAGE"
install -m 0755 "$BINARY_PATH" "${TAR_STAGE}/finkas"
install -m 0644 "$DESKTOP_FILE" "${TAR_STAGE}/finkas.desktop"
install -m 0644 "$ICON_FILE" "${TAR_STAGE}/finkas.png"

cat > "${TAR_STAGE}/install.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

SRC_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${HOME}/.local"

mkdir -p \
  "${PREFIX}/bin" \
  "${PREFIX}/share/applications" \
  "${PREFIX}/share/icons/hicolor/256x256/apps"

install -m 0755 "${SRC_DIR}/finkas" "${PREFIX}/bin/finkas"
install -m 0644 "${SRC_DIR}/finkas.png" "${PREFIX}/share/icons/hicolor/256x256/apps/finkas.png"
sed "s|^Exec=.*|Exec=${PREFIX}/bin/finkas|" "${SRC_DIR}/finkas.desktop" > "${PREFIX}/share/applications/finkas.desktop"
chmod 0644 "${PREFIX}/share/applications/finkas.desktop"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "${PREFIX}/share/applications" >/dev/null 2>&1 || true
fi

echo "Installed Finkas to ${PREFIX}/bin/finkas"
EOF
chmod 0755 "${TAR_STAGE}/install.sh"

cat > "${TAR_STAGE}/uninstall.sh" <<'EOF'
#!/usr/bin/env bash
set -euo pipefail

PREFIX="${HOME}/.local"
rm -f \
  "${PREFIX}/bin/finkas" \
  "${PREFIX}/share/applications/finkas.desktop" \
  "${PREFIX}/share/icons/hicolor/256x256/apps/finkas.png"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "${PREFIX}/share/applications" >/dev/null 2>&1 || true
fi

echo "Removed Finkas from ${PREFIX}"
echo "Local data (if any) remains in ${XDG_DATA_HOME:-$HOME/.local/share}/id.finkas.app"
EOF
chmod 0755 "${TAR_STAGE}/uninstall.sh"

TAR_OUT="${OUT_DIR}/Finkas_${VERSION}_linux-x86_64.tar.gz"
tar -C "$WORK_DIR" -czf "$TAR_OUT" "Finkas_${VERSION}_linux-x86_64"
echo "Created: $TAR_OUT"
