<script lang="ts">
  import { isNativeApp } from 'finkas/core/native-bridge';
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import { desktopStore } from '../lib/desktop-store.svelte';

  const formatWibClock = (d: Date) =>
    `${new Intl.DateTimeFormat('id-ID', {
      timeZone: 'Asia/Jakarta',
      hour: '2-digit',
      minute: '2-digit',
      hour12: false,
    }).format(d)} WIB`;

  let wibClock = $state(formatWibClock(new Date()));

  $effect(() => {
    const timer = setInterval(() => {
      wibClock = formatWibClock(new Date());
    }, 15_000);
    return () => clearInterval(timer);
  });

  let syncText = $derived.by(() => {
    if (desktopStore.isSyncing) return 'Menyinkronkan…';
    if (desktopStore.hasRemoteUpdate) return 'Ada pembaruan server';
    if (!desktopStore.lastSyncedAt) return 'Belum sinkron';
    const d = new Date(desktopStore.lastSyncedAt);
    if (!Number.isFinite(d.valueOf())) return 'Sinkron';
    return `Sinkron ${formatWibClock(d)}`;
  });

  let vaultLabel = $derived.by(() => {
    if (!isNativeApp()) return 'Web Session · IndexedDB';
    return desktopStore.runtimeInfo?.vaultMode === 'os-keyring'
      ? 'OS Keyring · SQLite WAL'
      : 'Vault Privat · SQLite WAL';
  });

  let backupLabel = $derived.by(() => {
    if (!desktopStore.lastAutoBackupAt) return null;
    const d = new Date(desktopStore.lastAutoBackupAt);
    if (!Number.isFinite(d.valueOf())) return null;
    return `Backup ${d.toLocaleDateString('id-ID', { timeZone: 'Asia/Jakarta', day: '2-digit', month: 'short' })}`;
  });
</script>

<footer class="desk-statusbar" aria-label="Bilah Status">
  <div class="sb-status-group">
    <span class="status-pill" title={desktopStore.online ? 'Terhubung ke internet' : 'Mode offline lokal'}>
      <span class="status-dot" class:offline={!desktopStore.online}></span>
      <span>{desktopStore.online ? 'Terhubung' : 'Offline'}</span>
    </span>

    <span class="status-pill tabular">{syncText}</span>

    <button
      type="button"
      class="status-pill"
      class:warn={desktopStore.pendingQueueCount > 0}
      onclick={() => desktopStore.setView('offline-queue')}
      title="Buka Antrean Offline"
    >
      <i class="ph ph-cloud-arrow-up" aria-hidden="true"></i>
      <span class="tabular">Antrean: {desktopStore.pendingQueueCount}</span>
    </button>
  </div>

  <div class="sb-status-group">
    {#if appStore.activeGroupName}
      <span class="status-pill" style="max-width: 180px; overflow: hidden; text-overflow: ellipsis;">
        {appStore.activeGroupName}
      </span>
    {/if}

    <span class="status-pill tabular">{wibClock}</span>

    <span class="status-pill" title="Penyimpanan kredensial dan antrean lokal">
      <i class="ph ph-lock-simple" aria-hidden="true"></i>
      <span>{vaultLabel}</span>
    </span>

    {#if backupLabel}
      <button
        type="button"
        class="status-pill"
        onclick={() => desktopStore.setView('settings')}
        title="Pengaturan Auto-Backup"
      >
        <i class="ph ph-hard-drives" aria-hidden="true"></i>
        <span>{backupLabel}</span>
      </button>
    {/if}

    <button
      type="button"
      class="status-pill tabular"
      onclick={() => desktopStore.checkUpdates()}
      title="Klik untuk memeriksa pembaruan Finkas"
    >
      v{desktopStore.appVersion}
    </button>
  </div>
</footer>
