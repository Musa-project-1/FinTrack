<script lang="ts">
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import { desktopStore, type DesktopView } from '../lib/desktop-store.svelte';

  interface NavItem {
    id: DesktopView;
    label: string;
    icon: string;
    badge?: number;
    adminOnly?: boolean;
    superAdminOnly?: boolean;
  }

  let navItems = $derived<NavItem[]>([
    { id: 'iuran', label: 'Status Iuran', icon: 'ph-table' },
    { id: 'history', label: 'Riwayat Kas', icon: 'ph-clock-counter-clockwise' },
    { id: 'stats', label: 'Statistik', icon: 'ph-chart-line-up' },
    { id: 'cash-report', label: 'Laporan Kas', icon: 'ph-file-text' },
    { id: 'master', label: 'Master Data', icon: 'ph-users-three', adminOnly: true },
    {
      id: 'offline-queue',
      label: 'Antrean Offline',
      icon: 'ph-cloud-arrow-up',
      badge: desktopStore.pendingQueueCount > 0 ? desktopStore.pendingQueueCount : undefined,
    },
    { id: 'audit', label: 'Audit Log', icon: 'ph-shield-check', superAdminOnly: true },
    { id: 'settings', label: 'Pengaturan & Backup', icon: 'ph-sliders-horizontal' },
  ]);

  let visibleNav = $derived(
    navItems.filter((item) => {
      if (item.superAdminOnly) return appStore.isSuperAdminView;
      if (item.adminOnly) return appStore.isAdminView;
      return true;
    })
  );

  let roleLabel = $derived.by(() => {
    if (!appStore.isAdminSession) return 'Mode Anggota';
    if (!appStore.isAdminView) return 'Pratinjau Anggota';
    return appStore.isSuperAdmin ? 'Super Admin' : 'Pengurus Kas';
  });
</script>

<aside class="desk-sidebar" class:sb-collapsed={desktopStore.sidebarCollapsed} aria-label="Navigasi Utama">
  <div class="sb-brand">
    <div class="sb-logo" aria-hidden="true">
      <img src="/icons/favicon.svg" alt="" />
    </div>
    {#if !desktopStore.sidebarCollapsed}
      <div class="sb-brand-meta">
        <span class="sb-brand-name">Finkas</span>
        <button
          type="button"
          class="sb-role-btn"
          class:is-admin={appStore.isAdminView}
          onclick={() => desktopStore.toggleAdminPreview()}
          title={appStore.isAdminSession ? 'Klik untuk beralih tampilan Pengurus / Anggota' : 'Klik untuk masuk sebagai Pengurus'}
        >
          <i class={appStore.isAdminView ? 'ph-fill ph-seal-check' : 'ph ph-user'} aria-hidden="true"></i>
          <span>{roleLabel}</span>
        </button>
      </div>
    {/if}
  </div>

  <div class="sb-cta-wrap">
    {#if appStore.isAdminView}
      <button
        type="button"
        class="sb-primary-btn"
        onclick={() => desktopStore.openComposer('iuran')}
        title="Catat Transaksi Baru (Ctrl+N)"
      >
        <i class="ph-bold ph-plus" aria-hidden="true"></i>
        {#if !desktopStore.sidebarCollapsed}
          <span>Catat Transaksi</span>
          <kbd>Ctrl+N</kbd>
        {/if}
      </button>
    {:else}
      <button
        type="button"
        class="sb-primary-btn"
        onclick={() => desktopStore.openAdminLogin()}
        title="Masuk sebagai Pengurus"
      >
        <i class="ph-bold ph-sign-in" aria-hidden="true"></i>
        {#if !desktopStore.sidebarCollapsed}
          <span>Masuk Pengurus</span>
        {/if}
      </button>
    {/if}
  </div>

  <div class="sb-scroll">
    <section aria-label="Daftar Grup Kas">
      {#if !desktopStore.sidebarCollapsed}
        <div class="sb-section-head">
          <span>Grup Kas</span>
          <button
            type="button"
            class="sb-role-btn"
            onclick={() => desktopStore.loadGroups()}
            title="Muat ulang daftar grup"
            aria-label="Muat ulang daftar grup"
          >
            <i class={desktopStore.groupsLoading ? 'ph ph-spinner-gap ph-spin' : 'ph ph-arrows-clockwise'} aria-hidden="true"></i>
          </button>
        </div>
      {/if}

      <div class="sb-nav">
        {#if appStore.groups.length === 0}
          {#if !desktopStore.sidebarCollapsed}
            <div style="padding: 8px 10px; font-size: 12px; color: var(--text-faint);">
              {desktopStore.groupsLoading ? 'Memuat grup…' : 'Belum ada grup tersedia.'}
            </div>
          {/if}
        {:else}
          {#each appStore.groups as group (group.id)}
            {@const unlocked = desktopStore.isGroupUnlocked(group.id)}
            {@const active = appStore.activeGroupId === group.id}
            <button
              type="button"
              class="sb-item"
              class:active={active}
              onclick={() => desktopStore.selectGroup(group.id)}
              title={`${group.nama} (${unlocked ? 'Terbuka' : 'Terkunci PIN'})`}
            >
              <i class={active ? 'ph-fill ph-folder-open' : 'ph ph-folder'} aria-hidden="true"></i>
              {#if !desktopStore.sidebarCollapsed}
                <span class="sb-item-label">{group.nama}</span>
                <i
                  class={unlocked ? 'ph-fill ph-lock-key-open sb-group-lock unlocked' : 'ph ph-lock-key sb-group-lock'}
                  aria-label={unlocked ? 'Terbuka' : 'Perlu PIN'}
                ></i>
              {/if}
            </button>
          {/each}
        {/if}
      </div>
    </section>

    <section aria-label="Menu Ruang Kerja">
      {#if !desktopStore.sidebarCollapsed}
        <div class="sb-section-head">
          <span>Ruang Kerja</span>
        </div>
      {/if}
      <nav class="sb-nav">
        {#each visibleNav as item (item.id)}
          <button
            type="button"
            class="sb-item"
            class:active={desktopStore.activeView === item.id}
            onclick={() => desktopStore.setView(item.id)}
            title={item.label}
          >
            <i class={`ph ${item.icon}`} aria-hidden="true"></i>
            {#if !desktopStore.sidebarCollapsed}
              <span class="sb-item-label">{item.label}</span>
              {#if item.badge !== undefined}
                <span class="sb-badge">{item.badge}</span>
              {/if}
            {/if}
          </button>
        {/each}
      </nav>
    </section>
  </div>

  <div class="sb-footer">
    {#if appStore.isAdminSession}
      <button
        type="button"
        class="sb-item"
        onclick={() => desktopStore.logoutAdmin()}
        title="Keluar sesi pengurus"
        style="color: var(--danger);"
      >
        <i class="ph ph-sign-out" aria-hidden="true"></i>
        {#if !desktopStore.sidebarCollapsed}
          <span class="sb-item-label">Keluar Pengurus</span>
        {/if}
      </button>
    {:else if !desktopStore.sidebarCollapsed}
      <div style="font-size: 11.5px; color: var(--text-faint); padding: 2px 4px;">
        Meja Kerja Bendahara · Offline-First
      </div>
    {/if}
  </div>
</aside>
