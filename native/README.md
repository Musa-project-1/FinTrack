# Finkas native builds

Finkas v2.1.5 runs as a **100% pure Rust + Slint** application (`crates/finkas-app`) backed by the shared pure-Rust domain crate (`crates/finkas-core`) and precompiled UI crate (`crates/finkas-ui`). It targets **Windows**, **Linux**, and **Android** with a single process, no WebView/Chromium runtime, and instant startup (pure Software Renderer on desktop at ~10–38 MB RAM, no GPU/Skia dependency).

## Workspace layout

| Path | Purpose |
| --- | --- |
| `crates/finkas-core` | Shared pure-Rust domain logic: API proxy, SQLite WAL offline queue, vault, external URL validation, accounting, dues matrix, CSV/HTML exports, attachments, auto-backup, and GitHub updater. |
| `crates/finkas-ui` | Precompiled Slint 1.19 UI crate compiled separately from `finkas-app` so Rust-only edits rebuild incrementally in seconds. |
| `crates/finkas-app` | Primary **Finkas v2.1.5** GUI (`finkas` desktop binary + `finkas_app` Android `cdylib`) built with Slint 1.19, motion engine, Kasi mascot, and native OS integration. |
| `dev.ps1` | Windows PowerShell shortcut script (`ui`, `ui-check`, `check`, `test`, `run`, `android-dev`, `stats`). |
| `packaging/windows` | Per-user Unicode NSIS installer script (`finkas.nsi`). |
| `packaging/linux` | Freedesktop `.desktop` file and `package-linux.sh` (`.deb`, `.rpm`, portable `.tar.gz`). |
| `packaging/android` | Self-contained Gradle + `NativeActivity` Android project (AGP 8.7.3, `id.finkas.app`, ABI-split release signing). |
| `releases/` | Release notes published with `v*-native` GitHub tags. |

## Features (`finkas-app` v2.1.5)

- **Responsive Desktop & Mobile Layouts:**
  - Desktop (`>= 860px`): Collapsible left sidebar, top bar with `Ctrl+K` Command Palette, main ledger canvas, docked right inspector, system tray icon, and 28px status bar.
  - Mobile / Android (`< 860px`): Top bar group-picker sheet, safe-area insets for status/gesture bars, bottom navigation bar with **Lainnya** sheet for Master Data, Offline Queue, Audit Log, transaction entry, and Settings.
- **Ledger & Admin Views:** Status Iuran (13-column matrix with bulk dues entry), Riwayat Kas (with formula-safe CSV export), Statistik (12-month cashflow and compliance charts), Laporan Kas Bulanan (WIB, blocks CSV/print on invalid entries), Master Data, Antrean Offline (per-group SQLite WAL queue), Audit Log (Super Admin), and Pengaturan & Backup.
- **Motion & Kasi Mascot:** Ambient aurora, staggered card entrances, KPI odometer rolls, liquid save button, verified save medallion, toast queue, and interactive Kasi mascot with 60 FPS rig animation.
- **Shortcuts (Desktop):** `Ctrl+N` (new transaction), `Ctrl+K` (command palette), `Ctrl+R` (refresh/sync), `Ctrl+1`–`5` (primary views), `Ctrl+Shift+P` (privacy mode), and `Esc` (close overlay/sheet).

## Data and security

- `crates/finkas-core` restricts API calls to the configured HTTPS origin, rejects redirects, and validates external links (WhatsApp, public Finkas origins, and GitHub releases).
- **App data directory:** Both v1.x and v2.x share `id.finkas.app` (`%LOCALAPPDATA%\id.finkas.app` on Windows, `${XDG_DATA_HOME:-~/.local/share}/id.finkas.app` on Linux, and Android `internal_data_path()`), preserving offline queues, preferences, and backup configuration across upgrades.
- **Vault modes:** Windows uses Credential Manager (`os-keyring`). Linux uses Secret Service when available and can fall back to private files. **Android currently uses plaintext app-private files (`FileVault`)** until Keystore-backed storage is implemented.
- **Local backups:** Auto-backup and JSON v2 snapshots store plaintext ledger and attachment data. Choose a private or encrypted directory.

## Building & running locally

### Windows (MSVC)

Requires stable Rust MSVC and Visual Studio Build Tools (C++ workload + Windows 10/11 SDK).

```powershell
rustup default stable-x86_64-pc-windows-msvc
cargo run --manifest-path native/Cargo.toml -p finkas-app --bin finkas
cargo build --manifest-path native/Cargo.toml -p finkas-app --bin finkas --release
```

Release `finkas.exe` uses the Windows GUI subsystem (no console window) and embeds `assets/finkas.ico` and `assets/finkas.manifest`.

### Windows (GNU / MSYS2 verification)

In PowerShell with MSYS2 UCRT64 tools ahead of Rust on `PATH`:

```powershell
$env:Path = "C:\PROGRA~2\msys64\ucrt64\bin;$HOME\.rustup\toolchains\stable-x86_64-pc-windows-gnu\bin;$env:Path"
cargo check --manifest-path native/Cargo.toml --workspace
cargo test --manifest-path native/Cargo.toml --workspace
cargo build --manifest-path native/Cargo.toml -p finkas-app --bin finkas
```

### Linux

Install system dependencies (Ubuntu 24.04 example):

```sh
sudo apt-get update
sudo apt-get install -y libxkbcommon-dev libwayland-dev libx11-dev libgl1-mesa-dev \
  libfontconfig1-dev libgtk-3-dev libayatana-appindicator3-dev \
  libssl-dev libsecret-1-dev libdbus-1-dev rpm
cargo build --manifest-path native/Cargo.toml -p finkas-app --bin finkas --release
```

### API origin configuration

The default API origin is `https://finkas.vercel.app`. Set `FINKAS_API_BASE_URL` to a bare trusted HTTPS origin at build time to embed a different default, or at runtime to override it. Debug builds also allow `http://localhost` and `http://127.0.0.1`.

## Packaging

### Windows NSIS installer

```powershell
makensis `
  "-DVERSION=2.1.5" `
  "-DBINARY=$PWD\native\target\release\finkas.exe" `
  "-DICON=$PWD\native\crates\finkas-app\assets\finkas.ico" `
  "-DOUTFILE=$PWD\native\target\release\bundle\Finkas_2.1.5_x64-setup.exe" `
  native\packaging\windows\finkas.nsi
```

### Linux `.deb`, `.rpm`, and portable `.tar.gz`

```sh
native/packaging/linux/package-linux.sh \
  native/target/release/finkas \
  2.1.5 \
  native/target/release/bundle
```

### Android APK / AAB

Requires JDK 21, Gradle 8.11.1, Android SDK (`platforms;android-36`, `platforms;android-35`, `build-tools;36.0.0`, `ndk;30.0.16248370`), `cargo-ndk`, and 64-bit Rust Android targets `aarch64-linux-android` and `x86_64-linux-android` (Android 8.0 / API 26+):

```sh
(cd native && cargo ndk --platform 26 -t arm64-v8a -t x86_64 \
  -o packaging/android/app/src/main/jniLibs \
  build -p finkas-app --lib --release)
gradle --project-dir native/packaging/android --no-daemon -PfinkasVersion=2.1.5 assembleRelease bundleRelease
```

| Artifact | Purpose |
| --- | --- |
| `Finkas_2.1.5_android-arm64.apk` | Recommended for Android phones (`arm64-v8a`, compressed ABI-split ~16 MB) |
| `Finkas_2.1.5_android-x86_64.apk` | Emulator / `x86_64` devices |
| `Finkas_2.1.5_android.aab` | Google Play Store bundle (`arm64-v8a` + `x86_64`) |

> **Upgrade notice (`v2.1.4` → `v2.1.5`):** Official Android releases starting with `v2.1.4` share the same permanent release keystore, so **`v2.1.4` upgrades to `v2.1.5` in-place** without uninstalling. Users still on older debug-signed builds (`v2.1.2`/`v2.1.3`) must **sync all pending offline queue items first**, uninstall the old app, and then install `Finkas_2.1.5_android-arm64.apk` (or `x86_64`).

## CI releases

Run **Actions → Native release → Run workflow** with an optional `api_base_url`, or push a tag matching `v*-native`. `.github/workflows/native-release.yml` uses `concurrency` (`cancel-in-progress: true`) and `Swatinem/rust-cache` across jobs, verifies web/API checks and the full Rust workspace, builds Windows (`.exe` NSIS), Linux (`.deb`, `.rpm`, `.tar.gz`), and Android (ABI-split `.apk` + `.aab`), and publishes the release as **Latest** only when all four jobs succeed, using notes from `native/releases/${GITHUB_REF_NAME}.md`.

### Required Android signing secrets (tagged releases)

Tagged `v*-native` releases fail fast in preflight unless all four GitHub Actions secrets are configured:

- `ANDROID_KEYSTORE_BASE64` — Base64-encoded release keystore (`.jks`)
- `ANDROID_KEYSTORE_PASSWORD` — Keystore password
- `ANDROID_KEY_ALIAS` — Signing key alias
- `ANDROID_KEY_PASSWORD` — Signing key password
- `ANDROID_EXPECTED_CERT_SHA256` *(optional secret or repository variable)* — Expected SHA-256 certificate fingerprint verified against both APKs and the AAB
