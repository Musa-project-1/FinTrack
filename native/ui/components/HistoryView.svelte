<script lang="ts">
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import {
    computeHistoryViewModel,
    formatLedgerRows,
  } from '../../../src/svelte/stores/history-model';
  import { desktopStore } from '../lib/desktop-store.svelte';
  import { exportLedgerCsv } from '../lib/ledger-exports';

  const PAGE_SIZE = 50;

  let searchQuery = $state('');
  let filter = $state<'semua' | 'masuk' | 'keluar' | 'iuran' | 'operasional'>('semua');
  let page = $state(1);

  let currentAppState = $derived({
    anggota: appStore.anggota,
    kategori: appStore.kategori,
    transaksi: appStore.transaksi,
    skippedMonths: appStore.skippedMonths,
    kasStart: appStore.kasStart,
    paymentAccount: appStore.paymentAccount,
  });

  let vm = $derived(
    computeHistoryViewModel(currentAppState, {
      filter,
      searchQuery,
      isAdmin: appStore.isAdminView,
    })
  );

  let totalPages = $derived(Math.max(1, Math.ceil(vm.filteredTrx.length / PAGE_SIZE)));

  $effect(() => {
    void filter;
    void searchQuery;
    if (page > totalPages) page = totalPages;
  });

  let pagedTrx = $derived.by(() => {
    const start = (page - 1) * PAGE_SIZE;
    return vm.filteredTrx.slice(start, start + PAGE_SIZE);
  });

  let rows = $derived(
    formatLedgerRows(pagedTrx, vm.anggotaById, vm.kategoriById, vm.hint).map((row, idx) => {
      const trx = pagedTrx[idx];
      const memberName =
        trx?.ID_Anggota && trx.ID_Anggota !== '-'
          ? vm.anggotaById.get(trx.ID_Anggota)?.Nama_Anggota || trx.ID_Anggota
          : '—';
      const dateObj = trx?.Timestamp ? new Date(trx.Timestamp) : null;
      const timeLabel =
        dateObj && Number.isFinite(dateObj.valueOf())
          ? dateObj.toLocaleTimeString('id-ID', {
              timeZone: 'Asia/Jakarta',
              hour: '2-digit',
              minute: '2-digit',
              hour12: false,
            })
          : '';
      return {
        ...row,
        timeLabel,
        memberName,
        hasProof: Boolean(trx?.Bukti),
      };
    })
  );

  let selectedTrxId = $derived(
    desktopStore.inspector.kind === 'receipt' || desktopStore.inspector.kind === 'edit-trx'
      ? desktopStore.inspector.trxId
      : ''
  );

  const setFilter = (next: typeof filter) => {
    filter = next;
    page = 1;
  };
</script>

<div class="toolbar-row">
  <div class="toolbar-left">
    <div class="search-wrap">
      <i class="ph ph-magnifying-glass" aria-hidden="true"></i>
      <input
        type="search"
        class="desk-input"
        bind:value={searchQuery}
        oninput={() => { page = 1; }}
        placeholder="Cari keterangan, anggota, kategori, ID…"
        aria-label="Cari riwayat kas"
      />
    </div>

    <div class="pill-group" role="tablist" aria-label="Filter Arus Kas">
      <button type="button" class="pill-btn" class:active={filter === 'semua'} onclick={() => setFilter('semua')}>
        Semua <span class="tabular">({vm.flowCounts.semua})</span>
      </button>
      <button type="button" class="pill-btn" class:active={filter === 'masuk'} onclick={() => setFilter('masuk')}>
        Masuk <span class="tabular">({vm.flowCounts.masuk})</span>
      </button>
      <button type="button" class="pill-btn" class:active={filter === 'keluar'} onclick={() => setFilter('keluar')}>
        Keluar <span class="tabular">({vm.flowCounts.keluar})</span>
      </button>
      <button type="button" class="pill-btn" class:active={filter === 'iuran'} onclick={() => setFilter('iuran')}>
        Iuran
      </button>
      <button type="button" class="pill-btn" class:active={filter === 'operasional'} onclick={() => setFilter('operasional')}>
        Operasional
      </button>
    </div>
  </div>

  <div class="toolbar-right">
    <button
      type="button"
      class="btn btn-sm"
      disabled={vm.filteredTrx.length === 0}
      onclick={() => exportLedgerCsv(vm.filteredTrx)}
    >
      <i class="ph ph-file-csv" aria-hidden="true"></i>
      <span>Ekspor CSV</span>
    </button>
  </div>
</div>

<div class="table-shell">
  {#if rows.length === 0}
    <div style="padding: 36px 16px; text-align: center; color: var(--text-muted); font-size: 13px;">
      Tidak ada transaksi yang cocok dengan pencarian atau filter.
    </div>
  {:else}
    <div class="table-scroll" style="max-height: calc(100vh - 210px);">
      <table class="ledger-table" aria-label="Tabel Riwayat Kas">
        <thead>
          <tr>
            <th style="width: 145px;">Tanggal WIB</th>
            <th>Keterangan</th>
            <th style="width: 150px;">Kategori</th>
            <th style="width: 160px;">Anggota</th>
            <th style="width: 72px; text-align: center;">Bukti</th>
            <th class="num" style="width: 150px;">Nominal</th>
          </tr>
        </thead>
        <tbody>
          {#each rows as row (row.id)}
            <tr
              class:selected={selectedTrxId === row.id}
              onclick={() => desktopStore.openReceipt(row.id)}
            >
              <td class="tabular" style="white-space: nowrap;">
                <div>{row.dateLabel}</div>
                {#if row.timeLabel}
                  <div style="font-size: 11px; color: var(--text-faint);">{row.timeLabel} WIB</div>
                {/if}
              </td>
              <td>
                <div style="font-weight: 700; color: var(--text-main);">{row.title}</div>
                <div class="tabular" style="font-size: 11px; color: var(--text-faint);">{row.id}</div>
              </td>
              <td>
                <span class="chip">{row.category}</span>
              </td>
              <td style="color: var(--text-muted); font-weight: 600;">{row.memberName}</td>
              <td style="text-align: center;">
                {#if row.hasProof}
                  <span class="chip paid" title="Memiliki bukti lampiran">
                    <i class="ph-fill ph-paperclip" aria-hidden="true"></i>
                  </span>
                {:else}
                  <span style="color: var(--text-faint);">—</span>
                {/if}
              </td>
              <td class="num">
                <span class={row.inflow ? 'amt-inflow money-sensitive' : 'amt-outflow money-sensitive'}>
                  {row.amountText}
                </span>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>

    <div class="pagination-bar">
      <span class="tabular">
        Menampilkan {(page - 1) * PAGE_SIZE + 1}–{Math.min(page * PAGE_SIZE, vm.filteredTrx.length)} dari {vm.filteredTrx.length} transaksi
      </span>
      <div style="display: flex; align-items: center; gap: 6px;">
        <button
          type="button"
          class="btn btn-sm"
          disabled={page <= 1}
          onclick={() => { page = Math.max(1, page - 1); }}
        >
          Sebelumnya
        </button>
        <span class="tabular" style="padding: 0 6px; font-weight: 700;">{page} / {totalPages}</span>
        <button
          type="button"
          class="btn btn-sm"
          disabled={page >= totalPages}
          onclick={() => { page = Math.min(totalPages, page + 1); }}
        >
          Berikutnya
        </button>
      </div>
    </div>
  {/if}
</div>
