# Finkas

[![CI](https://github.com/Musa-project-1/FinTrack/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/Musa-project-1/FinTrack/actions/workflows/ci.yml)
[![Native Release](https://github.com/Musa-project-1/FinTrack/actions/workflows/native-release.yml/badge.svg)](https://github.com/Musa-project-1/FinTrack/actions/workflows/native-release.yml)
[![Latest Release](https://img.shields.io/badge/release-v2.1.4--native-0ea5e9)](https://github.com/Musa-project-1/FinTrack/releases/latest)
[![Live Web App](https://img.shields.io/badge/web-finkas.vercel.app-0f172a)](https://finkas.vercel.app)

Aplikasi manajemen kas anggota dan kas operasional komunitas yang hadir dalam **dua edisi terpadu** di atas satu backend serverless yang sama:

1. **Finkas Web (Offline-First PWA)** — dibangun dengan **Svelte 5 + TypeScript + Tailwind CSS v4 + Vite 8** di frontend dan **Vercel Serverless Functions + Google Cloud Firestore** di backend.
2. **Finkas Native v2.1.4 (Windows, Linux, Android APK)** — **100% Pure Rust + Slint 1.19** (`finkas-core` + `finkas-app`), tanpa runtime WebView/Chromium, antrean offline SQLite WAL, penyimpanan kredensial OS Keyring, serta opsi **Mode Hemat RAM** (*Software Renderer*).

> Lihat [`PRD.md`](./.github/PRD.md) untuk spesifikasi produk lengkap, [`DESIGN.md`](./.github/DESIGN.md) untuk token desain *Hybrid Kinetic*, dan [`native/README.md`](./native/README.md) untuk panduan build serta packaging aplikasi native.

---

## 📦 Download / Instalasi Cepat (Native v2.1.4)

Seluruh installer resmi tersedia di **[GitHub Releases (Latest)](https://github.com/Musa-project-1/FinTrack/releases/latest)**:

| Platform | Paket | Catatan |
|---|---|---|
| **Windows (x64)** | `Finkas_2.1.4_x64-setup.exe` | Installer NSIS per-user Unicode (tanpa jendela konsol) |
| **Linux (x64)** | `.deb` / `.rpm` / `.tar.gz` | Paket distro & arsip portabel dengan integrasi `.desktop` |
| **Android (ARM64, disarankan)** | `Finkas_2.1.4_android-arm64.apk` | Direkomendasikan untuk ponsel Android 8.0+ (API 26+), ABI-split terkompresi ~16 MB |
| **Android (x86_64)** | `Finkas_2.1.4_android-x86_64.apk` | Untuk emulator / perangkat x86_64 (API 26+) |
| **Android App Bundle** | `Finkas_2.1.4_android.aab` | Bundle untuk distribusi Google Play Store |

> **Catatan migrasi Android (`v2.1.2` / `v2.1.3` → `v2.1.4`):** Mulai `v2.1.4`, paket Android ditandatangani dengan keystore rilis permanen. Pengguna yang sebelumnya memasang build debug-signed (`v2.1.2`/`v2.1.3`) harus **menyinkronkan seluruh transaksi offline terlebih dahulu**, menghapus (*uninstall*) versi lama, lalu memasang `Finkas_2.1.4_android-arm64.apk` (atau `x86_64`).
>
> **CI Signing Secrets:** Rilis bertag `v*-native` mewajibkan 4 GitHub Secrets: `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`, dan `ANDROID_KEY_PASSWORD` (opsional: `ANDROID_EXPECTED_CERT_SHA256` untuk verifikasi fingerprint).

Atau buka langsung versi web PWA di **[finkas.vercel.app](https://finkas.vercel.app)**.

---

## ✨ Fitur Utama

- **Portal Onboarding & Multi-Grup Terisolasi** — Halaman showcase publik (`onboarding.html`), pemilih grup instan, transisi arah *View Transitions*, serta isolasi data dan sesi per grup via PIN 4 digit.
- **Dashboard & Bento KPI** — Ringkasan saldo total, pemasukan/pengeluaran, tingkat kepatuhan iuran, pengeluaran terbesar, *sparkline* saldo bergulir 12 bulan (`Asia/Jakarta`, WIB), serta **4 Palet Fintech × mode Terang/Gelap/Otomatis**.
- **Matriks Iuran 12 Bulan & Aturan Nominal Kas** — Grid 12 bulan per anggota (desktop) dan card adaptif (mobile) dengan **aturan nominal uang kas per grup (`monthlyFee`)**, cicilan (`Sebagian`), `Kas Start` grup, bulan libur (`Libur`), pagination, serta seleksi massal.
- **Member Spotlight & Self-Pay** — Sematkan nama anggota untuk pantauan pribadi 12 bulan, buka struk bulan lunas, atau panduan bayar mandiri dengan pratinjau pesan WhatsApp bendahara.
- **Wizard Transaksi 3 Langkah, QuickPay & Bukti Lampiran** — Input iuran massal 3 langkah, pencatatan operasional, *QuickPay* rapel adaptif, pratinjau selisih saldo saat edit, dan lampiran bukti tervalidasi (JPEG/PNG/WebP/PDF `<= 512 KiB`).
- **Laporan Kas Bulanan (WIB) & Ekspor** — Kalkulasi Saldo Awal → Masuk/Keluar → Saldo Akhir WIB dengan **7 invarian integritas** (ekspor PDF/CSV otomatis diblokir jika ada baris invalid), sanitasi *formula injection* CSV, cetak rekap tahunan, dan teks pengingat WhatsApp.
- **Master Data, Super Admin, Audit Log & Backup** — CRUD anggota/kategori/bulan libur/rekening kas, **Login Google Super Admin 1-Klik** (via loopback bridge `/native-auth` di desktop), Tab Grup & Super Admin, Audit Log, serta snapshot JSON v2 / Auto-Backup Lokal.
- **Offline-First, Idempotensi & Mode Hemat RAM** — Transaksi offline disimpan per `groupId` dengan `operationId` idempoten (IndexedDB `finkas-offline-db` di Web, SQLite WAL di Native) serta opsi Mode Hemat RAM di desktop.

---

## 🔐 Model Keamanan

Browser dan aplikasi native **tidak pernah** mengakses Firestore secara langsung; seluruh akses ditolak oleh `.github/firestore.rules`:

```
match /{document=**} { allow read, write: if false; }
```

Seluruh operasi membaca dan menulis melewati Vercel Serverless Functions di `api/`:

| Aspek | Implementasi |
|---|---|
| Sesi & Token | Token HMAC bertanda tangan dengan TTL, `jti`, dan pencabutan sisi server (`revokedAfter`) lewat `api/_session.ts` |
| Kredensial | Password pengurus, password master, dan PIN grup di-hash dengan `scrypt` (`groups/{gid}/private/config`, `settings/app_config`) |
| Google Super Admin | Verifikasi token Google OAuth terhadap whitelist email server-only (`api/login-google.ts`) |
| Pembatasan Percobaan | Rate limiter atomik sisi server di Firestore per grup & per IP (`_ratelimit`) dengan perilaku fail-closed |
| Idempotensi & Integritas | Entropi ID `>= 64-bit`, `fsCreateIfAbsent` untuk cegah duplikat iuran, serta receipt atomik per `operationId` (`api/_transaction-idempotency.ts`) |
| Proteksi Klien & HTTP | Sanitasi formula CSV (`=`, `+`, `-`, `@`, `\t`, `\r`), zero `.innerHTML` di handler/renderer/form, plus CSP, HSTS, dan `X-Frame-Options: DENY` di `vercel.json` |
| Aplikasi Native & CI | Penyimpanan token via OS Keyring (Windows Credential Manager / Linux Secret Service; `FileVault` di Android), isolasi CSP loopback `/native-auth` (`form-action 'self' http://127.0.0.1:*` tanpa skrip inline), serta pin commit SHA di GitHub Actions |

---

## 🛠️ Teknologi

| Layer | Teknologi |
|---|---|
| **Web Frontend** | Svelte 5 (`^5.59.1`, `48` komponen `.svelte` & `97` modul `.ts`), TypeScript strict (`tsc --noEmit` + `svelte-check --tsgo`), Vite 8 MPA (`^8.3.8`), Tailwind CSS v4 (`31` file CSS / `29` partial), Service Worker (`sw.js` → `dist/sw.js`), IndexedDB |
| **Native Desktop & Android** | Pure Rust + Slint `1.19` (`finkas-core` + `finkas-app` v2.1.4), SQLite WAL offline queue, OS Keyring, `tokio`, `tray-icon`, `rfd`, NSIS (Windows), `.deb`/`.rpm`/`.tar.gz` (Linux), Gradle + `NativeActivity` (Android API 26+) |
| **Backend & Database** | Vercel Serverless Functions TypeScript (Node.js native TS ESM di `api/`), Google Cloud Firestore REST via Service Account |
| **Testing & Verifikasi** | `node --test` (`245` uji: `244` lulus, `1` dilewati tanpa `CHROME_BIN`) + **Vitest** (`338` uji di `43` file) + **`cargo test`** (`79` uji: `41` `finkas-app`, `34` `finkas-core`, `4` integrasi akuntansi) + `slint-viewer --check` + `scripts/verify.mjs` |

---

## 📁 Struktur Direktori

```
├── .github/                      # Workflow CI & native-release, PRD.md, DESIGN.md, & firestore.rules
├── api/                          # Vercel serverless functions TypeScript (gateway Firestore)
│   ├── data.ts                   # Gateway data terautentikasi (baca/tulis per grup)
│   ├── login.ts, login-google.ts # Autentikasi pengurus, master admin & Google Super Admin
│   ├── create-group.ts           # Manajemen grup (khusus Super Admin)
│   ├── verify-group-pin.ts       # Verifikasi PIN 4 digit per grup
│   └── _*.ts                     # Modul internal: sa, http, session, store, read, write-*, idempotency, attachments
├── assets/                       # Aset visual aplikasi web & onboarding
├── fonts/                        # Font lokal self-hosted (Plus Jakarta Sans, JetBrains Mono, Phosphor)
├── icons/                        # Ikon aplikasi & PWA manifest
├── native/                       # Workspace Pure Rust + Slint v2.1.4 (tanpa WebView/Chromium)
│   ├── crates/finkas-core/       # Logika domain murni, API proxy, SQLite WAL queue, vault, ekspor, updater
│   ├── crates/finkas-app/        # Aplikasi GUI Slint 1.19 (desktop binary + Android cdylib)
│   ├── packaging/                # Konfigurasi NSIS (Windows), .deb/.rpm/.tar.gz (Linux), & Gradle (Android)
│   ├── releases/                 # Catatan rilis untuk tag `v*-native`
│   └── README.md                 # Panduan build, konfigurasi, & packaging native
├── scripts/                      # render-shells.mjs, generate-dist-sw.mjs, bump.mjs, verify.mjs
├── src/
│   ├── entries/                  # Vite MPA entrypoints (workspace.ts, onboarding.ts, privacy.ts)
│   ├── styles/                   # Tailwind v4 + partial CSS modular (app.css, onboarding.css, app/, onboarding/)
│   ├── svelte/                   # Sumber Svelte 5 & TypeScript (48 .svelte + 97 .ts)
│   │   ├── components/           # Komponen reusable inti
│   │   ├── core/                 # Logika murni & sinkronisasi TS (config, state, dues, cash-report, offline*, native-bridge)
│   │   ├── dashboard/            # 8 komponen utama workspace (Overview, Bento, Spotlight, Matriks, Riwayat, Statistik)
│   │   ├── modals/               # 15 komponen isi modal (GroupPicker/Admin, Queue, Profil, Struk, SelfPay, Master, Audit, Laporan Kas)
│   │   ├── forms/                # 5 komponen kontrol interaktif (Checklist Iuran, Review Chips, QuickPay, YearGlider, StampPreview)
│   │   ├── shell/                # WorkspaceShell.svelte & komponen modal dengan handler Svelte native
│   │   ├── pages/                # Live root OnboardingShell.svelte, PrivacyShell.svelte, & kontroler pages (.ts)
│   │   ├── handlers/             # Kontroler fitur & form TypeScript
│   │   ├── stores/               # Store runes Svelte 5, workspace-sync, & view-model murni
│   │   └── ui/                   # Modul UI TypeScript (dropdown, picker, gestures, i18n, theme, kasi*, workspace)
│   ├── pages/                    # Template statis 404.html, offline.html, native-auth.html & boot-theme scripts
│   ├── types/                    # Tipe domain global (finkas.d.ts)
│   └── sw-register.js            # Registrasi Service Worker
├── tests/                        # Suite node:test (245 uji) + Vitest Svelte (tests/svelte/, 338 uji) + Playwright smoke
└── sw.js                         # Template Service Worker (precache & lifecycle offline)
```

---

## 🧑‍💻 Perintah Pengembangan

### Web (PWA & Serverless API)

```bash
npm run check                  # 1 perintah lengkap: build MPA + verify + typecheck (tsc strict & svelte-check) + uji Node & Vitest
npm run typecheck              # Jalankan `tsc --noEmit` (strict) + `svelte-check --tsgo`
npm run build                  # Build Vite MPA ke `dist/` + generate `dist/sw.js` precache manifest
npm test                       # Jalankan `npm run test:node` (245 uji) + `npm run test:vitest` (338 uji)
npm run release                # Naikkan versi cache/aset & sw.js (bump.mjs), lalu jalankan `npm run check`
python3 tests/browser/smoke.py # Jalankan smoke test Playwright terhadap `dist/` (Desktop & Mobile)
```

### Native (Pure Rust + Slint v2.1.4)

```bash
cargo test --manifest-path native/Cargo.toml --workspace
cargo run --manifest-path native/Cargo.toml -p finkas-app --bin finkas
```

Lihat **[`native/README.md`](./native/README.md)** untuk detail dependensi Linux, toolchain Windows/MSYS2, konfigurasi `FINKAS_API_BASE_URL`, serta perintah packaging `.exe`, `.deb`/`.rpm`/`.tar.gz`, dan `.apk`/`.aab`.

> Catatan: `dist/`, `index.html`, `onboarding.html`, `privacy.html`, `404.html`, `offline.html`, `native-auth.html`, `style.css`, dan `css/` adalah output hasil build yang di-gitignore agar root repo tetap rapi (selalu dihasilkan ulang saat `npm run build` / deploy Vercel).
