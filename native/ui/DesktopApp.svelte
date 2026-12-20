<script lang="ts">
  import { onMount } from 'svelte';
  import { appStore } from '../../src/svelte/stores/app.svelte';
  import { desktopStore } from './lib/desktop-store.svelte';
  import DesktopSidebar from './components/DesktopSidebar.svelte';
  import DesktopTopBar from './components/DesktopTopBar.svelte';
  import DesktopStatusBar from './components/DesktopStatusBar.svelte';
  import DesktopInspector from './components/DesktopInspector.svelte';
  import CommandPalette from './components/CommandPalette.svelte';
  import AuthDialog from './components/AuthDialog.svelte';
  import DuesView from './components/DuesView.svelte';
  import HistoryView from './components/HistoryView.svelte';
  import StatsView from './components/StatsView.svelte';
  import CashReportView from './components/CashReportView.svelte';
  import MasterView from './components/MasterView.svelte';
  import OfflineQueueView from './components/OfflineQueueView.svelte';
  import AuditLogView from './components/AuditLogView.svelte';
  import SettingsView from './components/SettingsView.svelte';

  onMount(() => {
    void desktopStore.boot();

    const onKeydown = (e: KeyboardEvent) => {
      const mod = e.ctrlKey || e.metaKey;
      const key = e.key.toLowerCase();

      if (mod && !e.altKey && !e.shiftKey && key === 'k') {
        e.preventDefault();
        desktopStore.toggleCommandPalette();
        return;
      }

      if (mod && e.shiftKey && !e.altKey && key === 'p') {
        e.preventDefault();
        desktopStore.togglePrivacy();
        return;
      }

      if (e.key === 'Escape') {
        if (desktopStore.commandPaletteOpen) {
          desktopStore.toggleCommandPalette(false);
          return;
        }
        if (desktopStore.authModal.kind !== 'none') {
          desktopStore.closeAuthModal();
          return;
        }
        if (desktopStore.inspector.kind !== 'none') {
          desktopStore.closeInspector();
          return;
        }
      }

      const active = document.activeElement;
      const isTyping =
        active?.matches('input, textarea, select') ||
        (active instanceof HTMLElement && active.isContentEditable);

      if (!mod || e.altKey || e.shiftKey || isTyping || desktopStore.commandPaletteOpen || desktopStore.authModal.kind !== 'none') {
        return;
      }

      if (key === 'n') {
        e.preventDefault();
        desktopStore.openComposer('iuran');
      } else if (key === 'r') {
        e.preventDefault();
        void desktopStore.syncNow();
      } else if (key === '1') {
        e.preventDefault();
        desktopStore.setView('iuran');
      } else if (key === '2') {
        e.preventDefault();
        desktopStore.setView('history');
      } else if (key === '3') {
        e.preventDefault();
        desktopStore.setView('stats');
      } else if (key === '4') {
        e.preventDefault();
        desktopStore.setView('cash-report');
      } else if (key === '5') {
        e.preventDefault();
        desktopStore.setView('master');
      }
    };

    window.addEventListener('keydown', onKeydown);
    return () => {
      window.removeEventListener('keydown', onKeydown);
      desktopStore.destroy();
    };
  });
</script>

<div class="desk-shell">
  <div class="desk-body" class:sidebar-collapsed={desktopStore.sidebarCollapsed}>
    <DesktopSidebar />

    <div class="desk-main-col">
      <DesktopTopBar />

      <div class="desk-workspace-split" class:has-inspector={desktopStore.inspector.kind !== 'none'}>
        <main class="desk-canvas">
          {#if desktopStore.isBooting}
            <div class="empty-state">
              <i class="ph ph-spinner-gap ph-spin" aria-hidden="true"></i>
              <h3>Menyiapkan Meja Kerja Finkas…</h3>
              <p>Memuat sesi lokal, konfigurasi vault, dan daftar grup kas.</p>
            </div>
          {:else if !appStore.activeGroupId && desktopStore.activeView !== 'settings'}
            <div class="empty-state">
              <i class="ph-duotone ph-folders" aria-hidden="true"></i>
              <h3>Pilih Grup Kas untuk Memulai</h3>
              <p>
                Pilih salah satu grup kas di bilah kiri atau tekan <kbd class="kbd-cap">Ctrl+K</kbd> untuk mencari dan membuka grup.
              </p>
              {#if appStore.groups.length > 0}
                <div style="display: flex; flex-wrap: wrap; justify-content: center; gap: 8px; margin-top: 8px;">
                  {#each appStore.groups as group (group.id)}
                    <button
                      type="button"
                      class="btn"
                      onclick={() => desktopStore.selectGroup(group.id)}
                    >
                      <i class={desktopStore.isGroupUnlocked(group.id) ? 'ph-fill ph-lock-key-open' : 'ph ph-lock-key'} aria-hidden="true"></i>
                      <span>{group.nama}</span>
                    </button>
                  {/each}
                </div>
              {/if}
            </div>
          {:else if desktopStore.activeView === 'iuran'}
            <DuesView />
          {:else if desktopStore.activeView === 'history'}
            <HistoryView />
          {:else if desktopStore.activeView === 'stats'}
            <StatsView />
          {:else if desktopStore.activeView === 'cash-report'}
            <CashReportView />
          {:else if desktopStore.activeView === 'master'}
            <MasterView />
          {:else if desktopStore.activeView === 'offline-queue'}
            <OfflineQueueView />
          {:else if desktopStore.activeView === 'audit'}
            <AuditLogView />
          {:else if desktopStore.activeView === 'settings'}
            <SettingsView />
          {/if}
        </main>

        <DesktopInspector />
      </div>
    </div>
  </div>

  <DesktopStatusBar />

  <nav class="mobile-bottom-nav" aria-label="Navigasi Cepat">
    <button type="button" class="mobile-nav-btn" class:active={desktopStore.activeView === 'iuran'} onclick={() => desktopStore.setView('iuran')}>
      <i class="ph ph-table" aria-hidden="true"></i>
      <span>Iuran</span>
    </button>
    <button type="button" class="mobile-nav-btn" class:active={desktopStore.activeView === 'history'} onclick={() => desktopStore.setView('history')}>
      <i class="ph ph-clock-counter-clockwise" aria-hidden="true"></i>
      <span>Riwayat</span>
    </button>
    <button type="button" class="mobile-nav-btn" class:active={desktopStore.activeView === 'stats'} onclick={() => desktopStore.setView('stats')}>
      <i class="ph ph-chart-line-up" aria-hidden="true"></i>
      <span>Statistik</span>
    </button>
    <button type="button" class="mobile-nav-btn" class:active={desktopStore.activeView === 'cash-report'} onclick={() => desktopStore.setView('cash-report')}>
      <i class="ph ph-file-text" aria-hidden="true"></i>
      <span>Laporan</span>
    </button>
    <button type="button" class="mobile-nav-btn" class:active={desktopStore.activeView === 'settings'} onclick={() => desktopStore.setView('settings')}>
      <i class="ph ph-sliders-horizontal" aria-hidden="true"></i>
      <span>Setelan</span>
    </button>
  </nav>
</div>

<CommandPalette />
<AuthDialog />
