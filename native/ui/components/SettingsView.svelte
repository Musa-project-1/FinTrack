<script lang="ts">
  import { onMount } from 'svelte';
  import {
    isNativeApp,
    nativeAutoBackupGetConfig,
    nativeAutoBackupPickFolder,
    nativeAutoBackupSetConfig,
  } from 'finkas/core/native-bridge';
  import { notifyStateChange } from 'finkas/core/state';
  import { showToast } from 'finkas/core/utils';
  import {
    exportJSONBackup,
    restoreJSONBackup,
    runManualAutoBackupNow,
  } from '../../../src/svelte/handlers/backup';
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import {
    desktopStore,
    type PaletteKey,
    type ThemeMode,
  } from '../lib/desktop-store.svelte';

  const PALETTES: Array<{ key: PaletteKey; label: string; color: string }> = [
    { key: 'cobalt', label: 'Cobalt', color: 'var(--sample-cobalt)' },
    { key: 'terracotta', label: 'Terracotta', color: 'var(--sample-terracotta)' },
    { key: 'charcoal', label: 'Charcoal', color: 'var(--sample-charcoal)' },
    { key: 'indigo', label: 'Indigo', color: 'var(--sample-indigo)' },
  ];

  const THEMES: Array<{ key: ThemeMode; label: string }> = [
    { key: 'light', label: 'Terang' },
    { key: 'dark', label: 'Gelap' },
    { key: 'auto', label: 'Otomatis' },
  ];

  const CURRENCY_FORMAT_KEY = 'finkas_currency_format';

  let currencyFormat = $state<'full' | 'compact'>('full');

  // ── Auto-Backup Lokal state (Desktop native) ────────────────────
  let isDesktopNative = $derived(isNativeApp() && desktopStore.runtimeInfo?.isDesktop !== false);
  let abLoading = $state(false);
  let abSaving = $state(false);
  let abRunning = $state(false);
  let abEnabled = $state(false);
  let abFolder = $state<string | null>(null);
  let abIntervalHours = $state(24);
  let abMaxFiles = $state(10);
  let abLastByGroup = $state<Record<string, string>>({});

  let abLastLabel = $derived.by(() => {
    const gid = appStore.activeGroupId;
    const raw = gid ? abLastByGroup[gid] : null;
    if (!raw) return 'Belum pernah';
    const d = new Date(raw);
    if (!Number.isFinite(d.valueOf())) return raw;
    return `${d.toLocaleString('id-ID', { timeZone: 'Asia/Jakarta', dateStyle: 'medium', timeStyle: 'short' })} WIB`;
  });

  // ── Snapshot JSON v2 state ──────────────────────────────────────
  let snapshotBusy = $state(false);
  let restoreInputEl = $state<HTMLInputElement | null>(null);

  let vaultBadge = $derived(
    desktopStore.runtimeInfo?.vaultMode === 'os-keyring'
      ? 'OS Keyring · SQLite WAL'
      : 'Vault Privat · SQLite WAL'
  );

  const readCurrencyFormat = (): 'full' | 'compact' => {
    try {
      return localStorage.getItem(CURRENCY_FORMAT_KEY) === 'compact' ? 'compact' : 'full';
    } catch {
      return 'full';
    }
  };

  const setCurrencyFormat = (mode: 'full' | 'compact') => {
    currencyFormat = mode;
    try {
      localStorage.setItem(CURRENCY_FORMAT_KEY, mode);
    } catch {}
    notifyStateChange();
    showToast(mode === 'compact' ? 'Format nominal ringkas aktif.' : 'Format nominal lengkap aktif.', 'info');
  };

  const loadAutoBackupConfig = async () => {
    if (!isNativeApp() || desktopStore.runtimeInfo?.isDesktop === false) return;
    abLoading = true;
    try {
      const cfg = await nativeAutoBackupGetConfig();
      abEnabled = Boolean(cfg.enabled);
      abFolder = cfg.folder || null;
      abIntervalHours = Number(cfg.intervalHours) || 24;
      abMaxFiles = Number(cfg.maxFiles) || 10;
      abLastByGroup = cfg.lastBackupAtByGroup || {};
    } catch {
      // Keep defaults if command unavailable in test or non-desktop runtime
    } finally {
      abLoading = false;
    }
  };

  const onPickBackupFolder = async () => {
    try {
      const picked = await nativeAutoBackupPickFolder();
      if (picked) {
        abFolder = picked;
        showToast('Folder backup dipilih. Klik Simpan Pengaturan untuk menerapkan.', 'info');
      }
    } catch {
      showToast('Gagal membuka dialog pemilih folder.', 'error');
    }
  };

  const onSaveAutoBackupConfig = async () => {
    if (abSaving) return;
    if (abEnabled && !abFolder) {
      showToast('Pilih folder backup terlebih dahulu sebelum mengaktifkan Auto-Backup.', 'warning');
      return;
    }
    const interval = Math.max(1, Math.min(720, Math.round(Number(abIntervalHours) || 24)));
    const maxFiles = Math.max(1, Math.min(100, Math.round(Number(abMaxFiles) || 10)));
    abIntervalHours = interval;
    abMaxFiles = maxFiles;
    abSaving = true;
    try {
      const saved = await nativeAutoBackupSetConfig({
        enabled: abEnabled,
        folder: abFolder,
        intervalHours: interval,
        maxFiles,
      });
      abEnabled = Boolean(saved.enabled);
      abFolder = saved.folder || null;
      abIntervalHours = Number(saved.intervalHours) || interval;
      abMaxFiles = Number(saved.maxFiles) || maxFiles;
      abLastByGroup = saved.lastBackupAtByGroup || abLastByGroup;
      showToast('Pengaturan Auto-Backup Lokal disimpan.', 'success');
    } catch {
      showToast('Gagal menyimpan konfigurasi Auto-Backup.', 'error');
    } finally {
      abSaving = false;
    }
  };

  const onRunBackupNow = async () => {
    if (abRunning) return;
    abRunning = true;
    try {
      await runManualAutoBackupNow();
      await loadAutoBackupConfig();
    } finally {
      abRunning = false;
    }
  };

  const onExportSnapshot = async () => {
    if (snapshotBusy) return;
    snapshotBusy = true;
    try {
      await exportJSONBackup();
    } finally {
      snapshotBusy = false;
    }
  };

  const onRestoreFileChange = (e: Event) => {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = '';
    if (!file) return;
    restoreJSONBackup(file);
  };

  onMount(() => {
    currencyFormat = readCurrencyFormat();
    void loadAutoBackupConfig();
    const onBackupSaved = () => { void loadAutoBackupConfig(); };
    document.addEventListener('finkas:backup-saved', onBackupSaved);
    return () => {
      document.removeEventListener('finkas:backup-saved', onBackupSaved);
    };
  });
</script>

<div class="settings-stack">
  <div>
    <h2 style="font-size: 16px; font-weight: 800;">Pengaturan &amp; Backup</h2>
    <p style="font-size: 12.5px; color: var(--text-muted);">
      Atur tampilan Hybrid Kinetic, privasi layar, auto-backup lokal desktop, dan pemulihan snapshot JSON v2.
    </p>
  </div>

  <!-- ── Tampilan & Privasi ──────────────────────────────────────── -->
  <section class="desk-card desk-card-stack">
    <div>
      <h3 class="desk-card-title">Tampilan &amp; Privasi</h3>
      <p class="desk-card-sub">Preferensi visual dan perlindungan nominal di layar meja kerja.</p>
    </div>

    <div class="form-field">
      <span class="insp-section-title">Harmoni Warna</span>
      <div style="display: flex; gap: 8px; flex-wrap: wrap;">
        {#each PALETTES as item (item.key)}
          <button
            type="button"
            class="btn btn-sm"
            class:btn-primary={desktopStore.palette === item.key}
            onclick={() => desktopStore.setPalette(item.key)}
          >
            <span
              style={`width: 10px; height: 10px; border-radius: 50%; background: ${item.color}; border: 1px solid rgba(0,0,0,0.2);`}
            ></span>
            <span>{item.label}</span>
          </button>
        {/each}
      </div>
    </div>

    <div class="desk-split-2" style="gap: 14px;">
      <div class="form-field">
        <span class="insp-section-title">Mode Tema</span>
        <div class="pill-group" style="width: fit-content;">
          {#each THEMES as t (t.key)}
            <button
              type="button"
              class="pill-btn"
              class:active={desktopStore.themeMode === t.key}
              onclick={() => desktopStore.setThemeMode(t.key)}
            >
              {t.label}
            </button>
          {/each}
        </div>
      </div>

      <div class="form-field">
        <span class="insp-section-title">Format Nominal</span>
        <div class="pill-group" style="width: fit-content;">
          <button
            type="button"
            class="pill-btn"
            class:active={currencyFormat === 'full'}
            onclick={() => setCurrencyFormat('full')}
          >
            Lengkap
          </button>
          <button
            type="button"
            class="pill-btn"
            class:active={currencyFormat === 'compact'}
            onclick={() => setCurrencyFormat('compact')}
          >
            Ringkas
          </button>
        </div>
      </div>
    </div>

    <div class="desk-divider"></div>

    <div class="setting-row">
      <div>
        <div class="setting-row-title">Mode Privasi Nominal</div>
        <div class="setting-row-sub">Sembunyikan angka rupiah saat berbagi layar (<kbd class="kbd-cap">Ctrl+Shift+P</kbd>).</div>
      </div>
      <button
        type="button"
        class="btn btn-sm"
        class:btn-primary={desktopStore.privacyMode}
        onclick={() => desktopStore.togglePrivacy()}
      >
        {desktopStore.privacyMode ? 'Aktif' : 'Nonaktif'}
      </button>
    </div>

    <div class="setting-row">
      <div>
        <div class="setting-row-title">Privasi Otomatis saat Jendela Tidak Aktif</div>
        <div class="setting-row-sub">
          Samarkan saldo otomatis saat berpindah jendela; fokus kembali akan memulihkan status privasi manual Anda.
        </div>
      </div>
      <button
        type="button"
        class="btn btn-sm"
        class:btn-primary={desktopStore.autoPrivacyBlur}
        onclick={() => desktopStore.setAutoPrivacyBlur(!desktopStore.autoPrivacyBlur)}
      >
        {desktopStore.autoPrivacyBlur ? 'Aktif' : 'Nonaktif'}
      </button>
    </div>
  </section>

  <!-- ── Auto-Backup Lokal (Pengurus) ────────────────────────────── -->
  {#if isDesktopNative && appStore.isAdminView}
    <section class="desk-card desk-card-stack">
      <div class="toolbar-row">
        <div>
          <h3 class="desk-card-title">Auto-Backup Lokal (Pengurus)</h3>
          <p class="desk-card-sub">
            Simpan snapshot server secara berkala ke folder lokal privat saat online dan antrean offline kosong.
          </p>
        </div>
        <button
          type="button"
          class="btn btn-sm btn-primary"
          disabled={abRunning || abLoading}
          onclick={onRunBackupNow}
        >
          <i class={abRunning ? 'ph ph-spinner-gap ph-spin' : 'ph ph-floppy-disk'} aria-hidden="true"></i>
          <span>{abRunning ? 'Membackup…' : 'Backup Sekarang'}</span>
        </button>
      </div>

      <label class="desk-check-row">
        <input type="checkbox" bind:checked={abEnabled} />
        <span>Aktifkan Auto-Backup otomatis setelah sinkronisasi remote</span>
      </label>

      <div class="form-field">
        <label for="ab-folder-path">Folder Penyimpanan Backup</label>
        <div style="display: flex; gap: 8px;">
          <input
            id="ab-folder-path"
            type="text"
            class="desk-input tabular"
            style="flex: 1;"
            readonly
            value={abFolder || 'Belum ada folder dipilih'}
          />
          <button type="button" class="btn btn-sm" onclick={onPickBackupFolder}>
            <i class="ph ph-folder-open" aria-hidden="true"></i>
            <span>Pilih Folder</span>
          </button>
        </div>
      </div>

      <div class="desk-split-2" style="gap: 12px;">
        <div class="form-field">
          <label for="ab-interval">Interval Backup (1–720 jam)</label>
          <input
            id="ab-interval"
            type="number"
            min="1"
            max="720"
            class="desk-input tabular"
            bind:value={abIntervalHours}
          />
        </div>
        <div class="form-field">
          <label for="ab-max-files">Retensi Maksimal (1–100 file/grup)</label>
          <input
            id="ab-max-files"
            type="number"
            min="1"
            max="100"
            class="desk-input tabular"
            bind:value={abMaxFiles}
          />
        </div>
      </div>

      <div class="setting-row" style="padding-top: 4px;">
        <div style="font-size: 12px; color: var(--text-muted);">
          Backup terakhir grup aktif: <strong class="tabular">{abLastLabel}</strong>
        </div>
        <button type="button" class="btn btn-sm" disabled={abSaving || abLoading} onclick={onSaveAutoBackupConfig}>
          {abSaving ? 'Menyimpan…' : 'Simpan Pengaturan'}
        </button>
      </div>

      <div class="chip warn" style="border-radius: 9px; padding: 8px 10px; white-space: normal; font-weight: 600;">
        <i class="ph ph-warning-circle" style="flex-shrink: 0;" aria-hidden="true"></i>
        <span>File backup JSON berisi data buku kas dan lampiran dalam teks biasa (plaintext). Batasi akses ke folder tujuan.</span>
      </div>
    </section>
  {/if}

  <!-- ── Cadangan & Pemulihan Snapshot JSON v2 ───────────────────── -->
  {#if appStore.isAdminView}
    <section class="desk-card desk-card-stack">
      <div>
        <h3 class="desk-card-title">Cadangan &amp; Pemulihan Snapshot JSON v2</h3>
        <p class="desk-card-sub">
          Ambil snapshot atomic langsung dari server atau pulihkan grup aktif dari file backup JSON (maksimal 20 MB).
        </p>
      </div>

      <div style="display: flex; gap: 10px; flex-wrap: wrap;">
        <button
          type="button"
          class="btn btn-primary"
          disabled={snapshotBusy || !appStore.activeGroupId}
          onclick={onExportSnapshot}
        >
          <i class="ph ph-download-simple" aria-hidden="true"></i>
          <span>{snapshotBusy ? 'Mengambil Snapshot…' : 'Unduh Snapshot JSON'}</span>
        </button>

        <input
          bind:this={restoreInputEl}
          type="file"
          accept=".json,application/json"
          style="display: none;"
          onchange={onRestoreFileChange}
        />
        <button
          type="button"
          class="btn"
          disabled={snapshotBusy || !appStore.activeGroupId}
          onclick={() => restoreInputEl?.click()}
        >
          <i class="ph ph-upload-simple" aria-hidden="true"></i>
          <span>Pulihkan dari File JSON</span>
        </button>
      </div>
    </section>
  {/if}

  <!-- ── Tentang & Pembaruan ─────────────────────────────────────── -->
  <section class="desk-card desk-card-stack">
    <div class="setting-row">
      <div>
        <div class="setting-row-title">Finkas Native <span class="tabular">v{desktopStore.appVersion}</span></div>
        <div class="setting-row-sub">
          {desktopStore.runtimeInfo?.platform || 'Web / Desktop'} · {vaultBadge}
        </div>
      </div>
      <button type="button" class="btn btn-sm" onclick={() => desktopStore.checkUpdates()}>
        <i class="ph ph-sparkle" aria-hidden="true"></i>
        <span>Periksa Pembaruan</span>
      </button>
    </div>
  </section>
</div>
