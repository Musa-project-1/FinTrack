<script lang="ts">
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import { desktopStore } from '../lib/desktop-store.svelte';

  let groupLabel = $derived(appStore.activeGroupName || 'Pilih Grup Kas');
</script>

<header class="desk-topbar">
  <button
    type="button"
    class="icon-btn"
    onclick={() => desktopStore.toggleSidebar()}
    title={desktopStore.sidebarCollapsed ? 'Perluas Sidebar' : 'Ciutkan Sidebar'}
    aria-label={desktopStore.sidebarCollapsed ? 'Perluas Sidebar' : 'Ciutkan Sidebar'}
  >
    <i class={desktopStore.sidebarCollapsed ? 'ph ph-sidebar-simple' : 'ph ph-caret-line-left'} aria-hidden="true"></i>
  </button>

  <div class="tb-breadcrumb" aria-label="Lokasi Aktif">
    <span class="tb-breadcrumb-group" title={groupLabel}>{groupLabel}</span>
    <span class="tb-breadcrumb-sep" aria-hidden="true">/</span>
    <span class="tb-breadcrumb-view">{desktopStore.viewLabel}</span>
  </div>

  <button
    type="button"
    class="tb-cmd-trigger"
    onclick={() => desktopStore.toggleCommandPalette(true)}
    aria-label="Buka Palet Perintah"
  >
    <i class="ph ph-magnifying-glass" aria-hidden="true"></i>
    <span>Cari anggota, transaksi, atau perintah…</span>
    <kbd class="kbd-cap">Ctrl+K</kbd>
  </button>

  <div class="tb-actions">
    <button
      type="button"
      class="icon-btn"
      class:has-update={desktopStore.hasRemoteUpdate}
      disabled={desktopStore.isSyncing}
      onclick={() => desktopStore.syncNow()}
      title="Sinkronkan Kas (Ctrl+R)"
    >
      <i
        class={desktopStore.isSyncing ? 'ph ph-spinner-gap ph-spin' : 'ph ph-arrows-clockwise'}
        aria-hidden="true"
      ></i>
      <span>
        {#if desktopStore.isSyncing}
          Memuat…
        {:else if desktopStore.hasRemoteUpdate}
          Data Baru
        {:else}
          Sinkron
        {/if}
      </span>
    </button>

    <button
      type="button"
      class="icon-btn"
      class:active={desktopStore.privacyMode}
      onclick={() => desktopStore.togglePrivacy()}
      title="Mode Privasi — Sembunyikan Nominal (Ctrl+Shift+P)"
      aria-pressed={desktopStore.privacyMode}
      aria-label="Mode Privasi"
    >
      <i class={desktopStore.privacyMode ? 'ph-fill ph-eye-slash' : 'ph ph-eye'} aria-hidden="true"></i>
    </button>

    <button
      type="button"
      class="icon-btn"
      onclick={() => desktopStore.toggleTheme()}
      title={desktopStore.isDark ? 'Ganti ke Tema Terang' : 'Ganti ke Tema Gelap'}
      aria-label={desktopStore.isDark ? 'Ganti ke Tema Terang' : 'Ganti ke Tema Gelap'}
    >
      <i class={desktopStore.isDark ? 'ph-fill ph-sun' : 'ph-fill ph-moon'} aria-hidden="true"></i>
    </button>
  </div>
</header>
