<script lang="ts">
  import { onMount } from 'svelte';
  import { confirmAction } from 'finkas/core/native-bridge';
  import {
    deleteOfflineTransaction,
    getGroupOfflineTransactions,
  } from 'finkas/core/offline';
  import type { OfflineItem } from 'finkas/core/offline-store';
  import { getActiveGroupId, getGroupName } from 'finkas/core/state';
  import { formatRp, showToast } from 'finkas/core/utils';
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import { desktopStore } from '../lib/desktop-store.svelte';

  let items = $state<OfflineItem[]>([]);
  let otherGroupCount = $state(0);
  let unscopedCount = $state(0);
  let loading = $state(false);
  let busyId = $state<number | null>(null);

  const ACTION_LABELS: Record<string, string> = {
    tambahTransaksi: 'Tambah Transaksi',
    tambahTransaksiMassal: 'Iuran Massal',
    editTransaksi: 'Koreksi Transaksi',
    hapusTransaksi: 'Hapus Transaksi',
    tambahAnggota: 'Tambah Anggota',
    updateStatusAnggota: 'Perbarui Anggota',
    hapusAnggota: 'Hapus Anggota',
    tambahKategori: 'Tambah Kategori',
    hapusKategori: 'Hapus Kategori',
    addSkippedMonth: 'Tambah Bulan Libur',
    removeSkippedMonth: 'Hapus Bulan Libur',
    setKasStart: 'Ubah Awal Kas',
    setPaymentAccount: 'Ubah Rekening Kas',
  };

  const formatWib = (iso?: string) => {
    if (!iso) return '—';
    const d = new Date(iso);
    if (!Number.isFinite(d.valueOf())) return iso;
    return `${d.toLocaleString('id-ID', { timeZone: 'Asia/Jakarta', dateStyle: 'medium', timeStyle: 'short' })} WIB`;
  };

  const summarizeItem = (item: OfflineItem): string => {
    const p = item.payload || {};
    const df = p.dataForm as Record<string, unknown> | undefined;
    if (df && typeof df.nominal !== 'undefined') {
      const amount = Number(df.nominal) || 0;
      const bulkCount = Array.isArray(df.arrIdAnggota) ? df.arrIdAnggota.length : 0;
      const period = df.bulanIuran && df.bulanIuran !== '-' ? `${df.bulanIuran} ${df.tahunIuran || ''}`.trim() : '';
      const ket = String(df.keterangan || '').trim();
      const parts = [
        bulkCount > 0 ? `${bulkCount} anggota × ${formatRp(amount)}` : formatRp(amount),
        period,
        ket,
      ].filter(Boolean);
      return parts.join(' · ');
    }
    if (typeof p.nama === 'string' && p.nama) return p.nama;
    if (typeof p.month === 'string' && p.month) return `Periode ${p.month}`;
    if (typeof p.kasStart === 'string') return p.kasStart || '(Kosong / Reset)';
    if (typeof p.id === 'string' && p.id) return p.id;
    if (typeof p.idAnggota === 'string') return p.idAnggota;
    if (typeof p.idKategori === 'string') return p.idKategori;
    if (typeof p.idTransaksi === 'string') return p.idTransaksi;
    return 'Perubahan grup';
  };

  const loadQueue = async () => {
    const gid = getActiveGroupId();
    if (!gid) {
      items = [];
      otherGroupCount = 0;
      unscopedCount = 0;
      await desktopStore.refreshQueueCount();
      return;
    }
    loading = true;
    try {
      const res = await getGroupOfflineTransactions(gid);
      items = Array.isArray(res?.items) ? res.items : [];
      otherGroupCount = Number(res?.otherGroupCount || 0);
      unscopedCount = Number(res?.unscopedCount || 0);
      await desktopStore.refreshQueueCount();
    } catch {
      items = [];
      otherGroupCount = 0;
      unscopedCount = 0;
      showToast('Gagal membaca antrean offline lokal.', 'error');
    } finally {
      loading = false;
    }
  };

  const onDeleteItem = async (item: OfflineItem) => {
    if (!appStore.isAdminView) return;
    const gid = getActiveGroupId();
    if (!gid) return;
    const actionLabel = ACTION_LABELS[item.payload?.action] || item.payload?.action || 'Item';
    const confirmed = await confirmAction(
      `Hapus "${actionLabel}" (${item.payload?.operationId || `#${item.id}`}) dari antrean offline? Perubahan ini tidak akan dikirim ke server.`,
      'Hapus dari Antrean'
    );
    if (!confirmed) return;
    busyId = item.id;
    try {
      const deleted = await deleteOfflineTransaction(item.id, gid);
      if (!deleted) {
        showToast('Item tidak dapat dihapus atau bukan milik grup aktif.', 'warning');
        return;
      }
      await loadQueue();
      showToast('Item berhasil dihapus dari antrean offline.', 'info');
    } catch {
      showToast('Gagal menghapus item dari antrean offline.', 'error');
    } finally {
      busyId = null;
    }
  };

  const onSyncClick = async () => {
    await desktopStore.syncNow();
    await loadQueue();
  };

  onMount(() => {
    void loadQueue();
    const refresh = () => { void loadQueue(); };
    window.addEventListener('finkas:queue-changed', refresh);
    window.addEventListener('finkas:offline-synced', refresh);
    window.addEventListener('finkas:group-changed', refresh);
    return () => {
      window.removeEventListener('finkas:queue-changed', refresh);
      window.removeEventListener('finkas:offline-synced', refresh);
      window.removeEventListener('finkas:group-changed', refresh);
    };
  });
</script>

<div class="toolbar-row">
  <div class="toolbar-left">
    <h2 style="font-size: 16px; font-weight: 800;">Antrean Offline</h2>
    {#if appStore.activeGroupId}
      <span class="chip">{getGroupName(appStore.activeGroupId) || appStore.activeGroupId}</span>
    {/if}
    {#if otherGroupCount > 0}
      <span class="chip warn tabular">{otherGroupCount} antrean di grup lain</span>
    {/if}
    {#if unscopedCount > 0}
      <span class="chip tabular">{unscopedCount} antrean tanpa grup</span>
    {/if}
  </div>

  <div class="toolbar-right">
    <button type="button" class="btn btn-sm" disabled={loading} onclick={loadQueue}>
      <i class="ph ph-arrows-clockwise" aria-hidden="true"></i>
      <span>Muat Ulang</span>
    </button>
    <button
      type="button"
      class="btn btn-sm btn-primary"
      disabled={desktopStore.isSyncing || items.length === 0}
      onclick={onSyncClick}
    >
      <i class={desktopStore.isSyncing ? 'ph ph-spinner-gap ph-spin' : 'ph ph-cloud-arrow-up'} aria-hidden="true"></i>
      <span>{desktopStore.isSyncing ? 'Menyinkronkan…' : 'Sinkronkan Sekarang'}</span>
    </button>
  </div>
</div>

<div class="desk-card" style="display: flex; align-items: center; justify-content: space-between; gap: 12px; flex-wrap: wrap;">
  <div>
    <div style="font-weight: 800; font-size: 14px;">
      {items.length === 0 ? 'Semua mutasi telah tersinkron' : `${items.length} mutasi menunggu dikirim`}
    </div>
    <div style="font-size: 12.5px; color: var(--text-muted);">
      Setiap perubahan offline disimpan di SQLite WAL lokal lengkap dengan idempotency key (<span class="tabular">operationId</span>) agar aman dikirim ulang tanpa duplikasi.
    </div>
  </div>
  <span class={desktopStore.online ? 'chip paid' : 'chip warn'}>
    {desktopStore.online ? 'Online' : 'Offline'}
  </span>
</div>

<div class="table-shell">
  {#if loading && items.length === 0}
    <div class="table-empty-msg">Memuat antrean offline…</div>
  {:else if items.length === 0}
    <div class="empty-state" style="border: 0; border-radius: 0;">
      <i class="ph-duotone ph-cloud-check" aria-hidden="true"></i>
      <h3>Antrean Bersih</h3>
      <p>
        {getActiveGroupId()
          ? `Tidak ada transaksi atau perubahan tertunda untuk grup ${getGroupName(getActiveGroupId())}.`
          : 'Pilih grup kas untuk melihat antrean offline.'}
      </p>
    </div>
  {:else}
    <div class="table-scroll">
      <table class="ledger-table" aria-label="Daftar Antrean Offline">
        <thead>
          <tr>
            <th style="width: 170px;">Aksi</th>
            <th style="width: 135px;">Grup</th>
            <th>Ringkasan / Nominal</th>
            <th style="width: 185px;">Operation ID</th>
            <th style="width: 165px;">Waktu Antre (WIB)</th>
            {#if appStore.isAdminView}
              <th class="num" style="width: 90px;">Kelola</th>
            {/if}
          </tr>
        </thead>
        <tbody>
          {#each items as item (item.id)}
            {@const gid = String(item.payload?.groupId || '')}
            <tr class="no-row-pointer">
              <td style="font-weight: 700;">
                {ACTION_LABELS[item.payload?.action] || item.payload?.action || 'Mutasi'}
              </td>
              <td>
                <span class="chip">{gid ? (getGroupName(gid) || gid) : '—'}</span>
              </td>
              <td class="money-sensitive" style="color: var(--text-main);">
                {summarizeItem(item)}
              </td>
              <td class="tabular" style="font-size: 11px; color: var(--text-muted);">
                {item.payload?.operationId || `#${item.id}`}
              </td>
              <td class="tabular" style="font-size: 12px; color: var(--text-muted); white-space: nowrap;">
                {formatWib(item.queuedAt)}
              </td>
              {#if appStore.isAdminView}
                <td class="num">
                  <button
                    type="button"
                    class="btn btn-sm btn-danger"
                    disabled={busyId === item.id || desktopStore.isSyncing}
                    onclick={() => onDeleteItem(item)}
                  >
                    Hapus
                  </button>
                </td>
              {/if}
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>
