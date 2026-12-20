<script lang="ts">
  import { byNewestTimestamp } from 'finkas/core/config';
  import { formatRp } from 'finkas/core/utils';
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import { desktopStore } from '../lib/desktop-store.svelte';
  import { exportLedgerCsv } from '../lib/ledger-exports';

  interface CommandEntry {
    id: string;
    category: 'Aksi' | 'Grup' | 'Anggota' | 'Transaksi';
    label: string;
    sub: string;
    icon: string;
    searchText: string;
    run: () => void;
  }

  let query = $state('');
  let selectedIndex = $state(0);
  let inputEl = $state<HTMLInputElement | null>(null);

  $effect(() => {
    if (desktopStore.commandPaletteOpen) {
      query = '';
      selectedIndex = 0;
      queueMicrotask(() => inputEl?.focus());
    }
  });

  const fuzzyScore = (needle: string, haystack: string): number => {
    if (!needle) return 1;
    const h = haystack.toLowerCase();
    const n = needle.toLowerCase().trim();
    if (!n) return 1;
    const idx = h.indexOf(n);
    if (idx !== -1) return 100 - idx;
    // Subsequence match
    let j = 0;
    for (let i = 0; i < h.length && j < n.length; i++) {
      if (h[i] === n[j]) j++;
    }
    return j === n.length ? 10 : 0;
  };

  let allEntries = $derived.by<CommandEntry[]>(() => {
    const items: CommandEntry[] = [
      {
        id: 'act-new-tx',
        category: 'Aksi',
        label: 'Catat Transaksi Baru',
        sub: 'Ctrl+N',
        icon: 'ph-plus-circle',
        searchText: 'catat transaksi baru iuran operasional tambah',
        run: () => desktopStore.openComposer('iuran'),
      },
      {
        id: 'act-sync',
        category: 'Aksi',
        label: 'Sinkronkan Kas',
        sub: 'Ctrl+R',
        icon: 'ph-arrows-clockwise',
        searchText: 'sinkronkan kas sync refresh muat ulang',
        run: () => { void desktopStore.syncNow(); },
      },
      {
        id: 'act-report',
        category: 'Aksi',
        label: 'Buka Laporan Kas Bulanan',
        sub: 'Buku Kas',
        icon: 'ph-file-text',
        searchText: 'laporan kas bulanan buku kas cetak',
        run: () => desktopStore.setView('cash-report'),
      },
      {
        id: 'act-csv',
        category: 'Aksi',
        label: 'Ekspor CSV Riwayat Kas',
        sub: 'Excel / CSV',
        icon: 'ph-file-csv',
        searchText: 'ekspor csv excel unduh riwayat kas',
        run: () => { void exportLedgerCsv(); },
      },
      {
        id: 'act-privacy',
        category: 'Aksi',
        label: desktopStore.privacyMode ? 'Nonaktifkan Mode Privasi' : 'Aktifkan Mode Privasi',
        sub: 'Ctrl+Shift+P',
        icon: desktopStore.privacyMode ? 'ph-eye' : 'ph-eye-slash',
        searchText: 'toggle privasi privacy blur sembunyikan saldo',
        run: () => desktopStore.togglePrivacy(),
      },
      {
        id: 'act-theme',
        category: 'Aksi',
        label: desktopStore.isDark ? 'Ganti ke Tema Terang' : 'Ganti ke Tema Gelap',
        sub: 'Tema',
        icon: desktopStore.isDark ? 'ph-sun' : 'ph-moon',
        searchText: 'ganti tema theme gelap terang dark light',
        run: () => desktopStore.toggleTheme(),
      },
      {
        id: 'act-update',
        category: 'Aksi',
        label: 'Periksa Pembaruan Aplikasi',
        sub: `v${desktopStore.appVersion}`,
        icon: 'ph-sparkle',
        searchText: 'periksa pembaruan update versi',
        run: () => { void desktopStore.checkUpdates(); },
      },
    ];

    for (const group of appStore.groups) {
      items.push({
        id: `grp-${group.id}`,
        category: 'Grup',
        label: group.nama,
        sub: desktopStore.isGroupUnlocked(group.id) ? 'Buka Grup' : 'Perlu PIN',
        icon: 'ph-folder',
        searchText: `grup ${group.nama} ${group.id}`,
        run: () => { void desktopStore.selectGroup(group.id); },
      });
    }

    for (const member of appStore.anggota) {
      if (member.Status_Aktif !== 'Aktif') continue;
      items.push({
        id: `mem-${member.ID_Anggota}`,
        category: 'Anggota',
        label: member.Nama_Anggota,
        sub: member.ID_Anggota,
        icon: 'ph-user',
        searchText: `anggota ${member.Nama_Anggota} ${member.ID_Anggota}`,
        run: () => desktopStore.openMember(member.ID_Anggota),
      });
    }

    const recent = [...appStore.transaksi].sort(byNewestTimestamp).slice(0, 30);
    for (const trx of recent) {
      const sign = trx.Tipe_Arus === 'Masuk' ? '+' : '−';
      const label = trx.Keterangan?.trim() || `${trx.Tipe_Arus} ${trx.Bulan_Iuran || ''}`.trim();
      items.push({
        id: `trx-${trx.ID_Transaksi}`,
        category: 'Transaksi',
        label,
        sub: `${sign}${formatRp(trx.Nominal)}`,
        icon: trx.Tipe_Arus === 'Masuk' ? 'ph-arrow-down-left' : 'ph-arrow-up-right',
        searchText: `transaksi ${trx.ID_Transaksi} ${label} ${trx.Bulan_Iuran} ${trx.Tahun_Iuran}`,
        run: () => desktopStore.openReceipt(trx.ID_Transaksi),
      });
    }

    return items;
  });

  let filtered = $derived.by(() => {
    const q = query.trim();
    if (!q) return allEntries.slice(0, 14);
    return allEntries
      .map((entry) => ({ entry, score: fuzzyScore(q, `${entry.label} ${entry.searchText} ${entry.sub}`) }))
      .filter((item) => item.score > 0)
      .sort((a, b) => b.score - a.score)
      .slice(0, 20)
      .map((item) => item.entry);
  });

  $effect(() => {
    if (selectedIndex >= filtered.length) {
      selectedIndex = Math.max(0, filtered.length - 1);
    }
  });

  const execute = (entry: CommandEntry) => {
    desktopStore.toggleCommandPalette(false);
    entry.run();
  };

  const onKeydown = (e: KeyboardEvent) => {
    if (e.key === 'Escape') {
      e.preventDefault();
      desktopStore.toggleCommandPalette(false);
      return;
    }
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      if (filtered.length > 0) selectedIndex = (selectedIndex + 1) % filtered.length;
      return;
    }
    if (e.key === 'ArrowUp') {
      e.preventDefault();
      if (filtered.length > 0) selectedIndex = (selectedIndex - 1 + filtered.length) % filtered.length;
      return;
    }
    if (e.key === 'Enter' && filtered[selectedIndex]) {
      e.preventDefault();
      execute(filtered[selectedIndex]);
    }
  };
</script>

{#if desktopStore.commandPaletteOpen}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="desk-overlay"
    onclick={(e) => { if (e.target === e.currentTarget) desktopStore.toggleCommandPalette(false); }}
    onkeydown={onKeydown}
  >
    <div class="cmd-dialog" role="dialog" aria-modal="true" aria-label="Palet Perintah">
      <div class="cmd-input-row">
        <i class="ph ph-magnifying-glass" style="font-size: 18px; color: var(--text-muted);" aria-hidden="true"></i>
        <input
          bind:this={inputEl}
          type="text"
          bind:value={query}
          placeholder="Ketik nama anggota, grup, transaksi, atau perintah…"
          aria-label="Cari di Palet Perintah"
        />
        <kbd class="kbd-cap">Esc</kbd>
      </div>

      <div class="cmd-list" role="listbox">
        {#if filtered.length === 0}
          <div style="padding: 24px 12px; text-align: center; color: var(--text-muted); font-size: 13px;">
            Tidak ada hasil yang cocok untuk "{query}".
          </div>
        {:else}
          {#each filtered as entry, idx (entry.id)}
            <button
              type="button"
              role="option"
              aria-selected={idx === selectedIndex}
              class="cmd-item"
              class:active={idx === selectedIndex}
              onmouseenter={() => { selectedIndex = idx; }}
              onclick={() => execute(entry)}
            >
              <i class={`ph ${entry.icon}`} style="font-size: 16px;" aria-hidden="true"></i>
              <span style="min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;">
                {entry.label}
              </span>
              <span class="chip" style="font-size: 10px; padding: 1px 6px;">{entry.category}</span>
              <span class="cmd-item-sub" class:money-sensitive={entry.category === 'Transaksi'}>{entry.sub}</span>
            </button>
          {/each}
        {/if}
      </div>
    </div>
  </div>
{/if}
