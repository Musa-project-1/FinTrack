# Finkas native builds

The Tauri 2 shell in `src-tauri` embeds the dedicated desktop frontend built by `npm run build:native` (`native/ui/`, emitting into `native/dist/`). The TypeScript bridge in `src/svelte/core/native-bridge.ts` selects IPC only when the WebView provides a callable `__TAURI_INTERNALS__.invoke`. Web clients keep the PWA build (`npm run build`), fetch, IndexedDB, local sessions and the service worker. Native clients skip service worker registration and background sync.

## Native v1.2.0 — Meja Kerja Bendahara

The desktop workspace uses a 4-zone Hybrid Kinetic layout: collapsible left sidebar (`DesktopSidebar`), top command bar (`DesktopTopBar` with `Ctrl+K` Command Palette), main ledger canvas, docked right inspector (`DesktopInspector`), and 28px status bar (`DesktopStatusBar`).

- **Views**: Status Iuran (13-column sticky matrix), Riwayat Kas, Statistik, Laporan Kas Bulanan (WIB with strict invalid-transaction export blocking), Master Data (Anggota, Kategori, Aturan Kas & Rekening, and Super Admin Grup/Whitelist), Antrean Offline (SQLite WAL inspection, retry, delete), Audit Log (Super Admin), and Pengaturan & Backup.
- **Bulk Iuran & QuickPay**: Click any cell in the Dues Matrix to open the Member Inspector with inline QuickPay, or open **+ Catat Transaksi** (`Ctrl+N`) to batch-record iuran across multiple unpaid members (`tambahTransaksiMassal` with idempotent `operationId`).
- **Shortcuts**: `Ctrl`/`Cmd` with `N` (new transaction), `K` (command palette), `R` (sync/refresh), `1`–`5` (Iuran, Riwayat, Statistik, Laporan Kas, Master Data), `Shift+P` (privacy mode, active even inside forms), and `Esc` (close overlay/inspector).
- **Title, Tray & Focus Privacy**: Desktop windows show the active group in the title. Use **Buka Folder** after saving a CSV, JSON backup or receipt. The tray menu opens a new transaction, refreshes data or toggles privacy. Enable **Privasi Otomatis saat Jendela Tidak Aktif** under **Pengaturan & Backup** to mask balances while unfocused without overwriting your manual privacy setting.
- **Backups**: On desktop, choose a private folder under **Auto-Backup Lokal (Pengurus)**. **Backup Sekarang** saves a server snapshot on demand. When enabled, automatic backups run after successful remote syncs for signed-in administrators with an empty offline queue (interval 1–720 hours, retention 1–100 files per group). **These JSON files contain plaintext ledger and attachment data.** Full Snapshot JSON v2 export/restore is also available with ≤20 MB, schema, and cross-group confirmation checks.

## Data and security

- `crates/finkas-core` provides the restricted API proxy, SQLite offline queue, vault, external URL checks and accounting tests. The server still authorizes each request. Never package server credentials.
- The WebView stays local. Rust permits only the configured API endpoints, refuses redirects and limits external HTTPS links to WhatsApp, the public Finkas origins and Finkas GitHub releases. Google Super Admin sign-in is unavailable in native builds. Use the master password.
- Startup migrates five legacy session fields out of WebView local storage. Windows uses the OS keyring. Linux can fall back to private files. **Android and the Linux file fallback store plaintext in app-private files.** Replace the Android fallback with Keystore-backed protection before distributing to users. Ledger caches and the SQLite queue also contain sensitive data.
- Desktop exports use a save dialog. Android replaces same-named files atomically under the app's private `exports/` directory. Print previews use temporary HTML with a restrictive CSP. Opening private files in an external viewer can fail on Android.

## Windows

Use Node 26, WebView2, stable Rust MSVC and Visual Studio 2022 Build Tools with Desktop development with C++, `Microsoft.VisualStudio.Component.VC.Tools.x86.x64` and a Windows 10 or 11 SDK. Run these commands in PowerShell from the repository root.

```powershell
rustup default stable-x86_64-pc-windows-msvc
npm ci
npm install --global @tauri-apps/cli@2.13.1
Push-Location native/src-tauri
tauri build --bundles nsis,msi
Pop-Location
```

The build hook compiles the frontend. Find installers in `native/target/release/bundle/`. For development run `tauri dev` from `native/src-tauri`. It serves the built frontend on port 4173.

The default API origin is `https://finkas.vercel.app`. Set `$env:FINKAS_API_BASE_URL = 'https://your-trusted-host.example'` before building to embed a different default, or before launching to override it at runtime. Use a trusted bare HTTPS origin without a path, query or credentials. Only debug builds accept HTTP on localhost or 127.0.0.1.

### GNU verification on Windows

In a separate PowerShell session, put the MSYS2 UCRT64 tools before Rust so GCC loads its own DLLs. Adjust the paths to your installation. The short path below points to `C:\Program Files (x86)\msys64`.

```powershell
$env:Path = "C:\PROGRA~2\msys64\ucrt64\bin;$HOME\.rustup\toolchains\stable-x86_64-pc-windows-gnu\bin;$env:Path"
npm ci
npm run check
cargo test --manifest-path native/Cargo.toml --workspace
cargo check --manifest-path native/Cargo.toml --workspace
cargo check --manifest-path native/Cargo.toml -p finkas-tauri --features tauri/custom-protocol
```

## Release artifacts

Run **Actions → Native release → Run workflow** with an optional `api_base_url`, or push a tag matching `v*-native`. The workflow in `.github/workflows/native-release.yml` verifies the frontend and Rust workspace, then uploads Windows NSIS and MSI, Linux DEB, RPM and AppImage, and Android APK and AAB artifacts to the run.

Android uses NDK 28 and API 24 Clang for arm64, armv7 and x86_64. Set all four repository secrets `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and `ANDROID_KEY_PASSWORD` for an aligned, signed APK and signed AAB. With any secret missing, the workflow builds only a debug APK for testing. Download and extract the Android artifact. Enable USB debugging on a test device, authorize the computer and run the following with Android SDK Platform Tools, substituting the actual APK path.

```sh
adb devices
adb install -r path/to/finkas.apk
```

Test PIN sign-in, restart, offline queue replay, repeated exports and print preview. Updates require the same signing key. Use a fresh test profile when switching keys to avoid losing queued transactions.

## Desktop updater

Use **Periksa Pembaruan** in About or **Tampilan & Bahasa**. Android and desktop builds without updater keys check GitHub Releases and offer **Unduh Rilis**. Signed desktop builds ask for confirmation before installation and restart.

Generate the key pair once on a trusted machine outside the checkout with `tauri signer generate -w finkas.key`. Keep a secure backup of the private key and password. Set GitHub Actions secrets `TAURI_SIGNING_PRIVATE_KEY` to the contents of `finkas.key`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` to its password and `TAURI_UPDATER_PUBKEY` to the contents of `finkas.key.pub`. Use the same key pair for subsequent releases. CI enables updater artifacts only when both keys are present.

Before publishing a signed release, attach a Tauri v2 `latest.json` manifest to the draft alongside the installers and their `.sig` files. Set `version` to the native version without the tag suffix. Under `platforms`, give `windows-x86_64` and `linux-x86_64` the HTTPS release asset `url` and matching `.sig` file contents as `signature` for the Windows installer and Linux AppImage. Verify the published manifest is available at `https://github.com/Musa-project-1/FinTrack/releases/latest/download/latest.json`. A missing manifest prevents signed builds from checking for updates.
