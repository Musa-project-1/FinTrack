<script lang="ts">
  import { NAMA_BULAN, byNewestTimestamp } from 'finkas/core/config';
  import { billingPeriod } from 'finkas/core/dues';
  import { formatRp } from 'finkas/core/utils';
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import {
    buildMemberRowVM,
    computeRekapViewModel,
    type RekapCell,
  } from '../../../src/svelte/stores/rekap-model';
  import { desktopStore } from '../lib/desktop-store.svelte';
  import { copyDuesReminderWa, printAnnualDuesRecap } from '../lib/ledger-exports';

  let searchVal = $state('');
  let statusFilter = $state<'all' | 'unpaid' | 'paid'>('all');

  const EMPTY_SET = new Set<string>();

  let currentAppState = $derived({
    anggota: appStore.anggota,
    kategori: appStore.kategori,
    transaksi: appStore.transaksi,
    skippedMonths: appStore.skippedMonths,
    kasStart: appStore.kasStart,
    paymentAccount: appStore.paymentAccount,
  });

  let yearOptions = $derived.by(() => {
    const base = billingPeriod().year;
    const set = new Set<number>([base - 1, base, base + 1, desktopStore.selectedYear]);
    for (const trx of appStore.transaksi) {
      const y = Number(trx.Tahun_Iuran);
      if (Number.isInteger(y) && y >= 2020 && y <= 2100) set.add(y);
    }
    return [...set].sort((a, b) => b - a);
  });

  let totals = $derived.by(() => {
    let inflow = 0;
    let outflow = 0;
    for (const trx of appStore.transaksi) {
      const n = Number(trx.Nominal) || 0;
      if (trx.Tipe_Arus === 'Masuk') inflow += n;
      else if (trx.Tipe_Arus === 'Keluar') outflow += n;
    }
    return { inflow, outflow, balance: inflow - outflow };
  });

  let vm = $derived(
    computeRekapViewModel(currentAppState, {
      year: String(desktopStore.selectedYear),
      pinnedId: null,
      isAdmin: appStore.isAdminView,
      newlyPaidKeys: EMPTY_SET,
      expandedIds: EMPTY_SET,
      statusFilter,
      searchVal,
      stampStyle: 'seal',
    })
  );

  let compliancePct = $derived.by(() => {
    const expected = vm.ledger.members.reduce((sum, m) => sum + m.expectedTotal, 0);
    const paid = vm.ledger.members.reduce((sum, m) => sum + m.paidTotal, 0);
    return expected > 0 ? Math.min(100, Math.round((paid / expected) * 100)) : 100;
  });

  let rows = $derived(
    vm.filteredAnggota.map((ang) =>
      buildMemberRowVM(ang, vm.ledger, {
        year: String(desktopStore.selectedYear),
        pinnedId: null,
        isAdmin: appStore.isAdminView,
        newlyPaidKeys: EMPTY_SET,
        expandedIds: EMPTY_SET,
      })
    )
  );

  const cellStatusClass = (status: string) => {
    if (status === 'Lunas') return 'status-paid';
    if (status === 'Sebagian') return 'status-partial';
    if (status === 'Belum') return 'status-unpaid';
    if (status === 'Nanti') return 'status-upcoming';
    return 'status-exempt';
  };

  const onCellClick = (memberId: string, cell: RekapCell) => {
    if (cell.status === 'Libur') return;
    if (cell.isPaid) {
      const matches = appStore.transaksi
        .filter(
          (t) =>
            t.ID_Anggota === memberId &&
            t.Tipe_Arus === 'Masuk' &&
            t.Bulan_Iuran === cell.bulan &&
            Number(t.Tahun_Iuran) === desktopStore.selectedYear &&
            Number(t.Nominal) > 0
        )
        .sort(byNewestTimestamp);
      if (matches.length === 1) {
        desktopStore.openReceipt(matches[0].ID_Transaksi);
        return;
      }
      desktopStore.openMember(memberId);
      return;
    }

    if (appStore.isAdminView) {
      desktopStore.openMember(memberId, cell.idx, desktopStore.selectedYear);
    } else {
      desktopStore.openMember(memberId, cell.idx, desktopStore.selectedYear);
    }
  };
</script>

<section class="kpi-grid-3" aria-label="Ringkasan Kas">
  <div class="kpi-card hero">
    <div class="kpi-label">
      <span>Saldo Kas Total</span>
      <span class="chip paid tabular">{compliancePct}% Patuh</span>
    </div>
    <div class="kpi-value money-sensitive">{formatRp(totals.balance)}</div>
    <div class="kpi-sub">
      <span class="tabular">{vm.ledger.members.length} anggota aktif</span>
      <span>·</span>
      <span class={vm.ledger.unpaidCount > 0 ? 'chip warn tabular' : 'chip paid tabular'}>
        {vm.ledger.unpaidCount > 0
          ? `${vm.ledger.unpaidCount} nunggak (${formatRp(vm.ledger.arrears)})`
          : 'Tidak ada tunggakan'}
      </span>
    </div>
  </div>

  <div class="kpi-card">
    <div class="kpi-label">
      <span>Total Pemasukan</span>
      <i class="ph-fill ph-arrow-down-left" style="color: var(--income);" aria-hidden="true"></i>
    </div>
    <div class="kpi-value inflow money-sensitive">+{formatRp(totals.inflow)}</div>
    <div class="kpi-sub">Seluruh pemasukan iuran &amp; kas masuk</div>
  </div>

  <div class="kpi-card">
    <div class="kpi-label">
      <span>Total Pengeluaran</span>
      <i class="ph-fill ph-arrow-up-right" style="color: var(--text-muted);" aria-hidden="true"></i>
    </div>
    <div class="kpi-value money-sensitive">−{formatRp(totals.outflow)}</div>
    <div class="kpi-sub">Seluruh pengeluaran operasional kas</div>
  </div>
</section>

<div class="toolbar-row">
  <div class="toolbar-left">
    <select
      class="desk-select tabular"
      aria-label="Pilih Tahun Rekap"
      value={desktopStore.selectedYear}
      onchange={(e) => desktopStore.setYear(Number(e.currentTarget.value))}
    >
      {#each yearOptions as yr (yr)}
        <option value={yr}>{yr}</option>
      {/each}
    </select>

    <div class="search-wrap">
      <i class="ph ph-magnifying-glass" aria-hidden="true"></i>
      <input
        type="search"
        class="desk-input"
        bind:value={searchVal}
        placeholder="Cari nama anggota…"
        aria-label="Cari nama anggota"
      />
    </div>

    <div class="pill-group" role="tablist" aria-label="Filter Status Iuran">
      <button
        type="button"
        class="pill-btn"
        class:active={statusFilter === 'all'}
        onclick={() => { statusFilter = 'all'; }}
      >
        Semua <span class="tabular">({vm.counts.all})</span>
      </button>
      <button
        type="button"
        class="pill-btn"
        class:active={statusFilter === 'unpaid'}
        onclick={() => { statusFilter = 'unpaid'; }}
      >
        Nunggak <span class="tabular">({vm.counts.unpaid})</span>
      </button>
      <button
        type="button"
        class="pill-btn"
        class:active={statusFilter === 'paid'}
        onclick={() => { statusFilter = 'paid'; }}
      >
        Lunas <span class="tabular">({vm.counts.paid})</span>
      </button>
    </div>
  </div>

  <div class="toolbar-right">
    <button type="button" class="btn btn-sm" onclick={() => copyDuesReminderWa()}>
      <i class="ph ph-whatsapp-logo" aria-hidden="true"></i>
      <span>Salin Pengingat WA</span>
    </button>
    <button type="button" class="btn btn-sm" onclick={() => printAnnualDuesRecap(desktopStore.selectedYear)}>
      <i class="ph ph-printer" aria-hidden="true"></i>
      <span>Cetak Rekap Tahunan</span>
    </button>
  </div>
</div>

<div class="table-shell">
  {#if rows.length === 0}
    <div style="padding: 32px 16px; text-align: center; color: var(--text-muted); font-size: 13px;">
      Tidak ada anggota yang sesuai dengan filter saat ini.
    </div>
  {:else}
    <div class="table-scroll">
      <table class="matrix-table" aria-label={`Matriks Iuran Tahun ${desktopStore.selectedYear}`}>
        <thead>
          <tr>
            <th>Anggota ({rows.length})</th>
            {#each NAMA_BULAN as bulan (bulan)}
              <th>{bulan.slice(0, 3)}</th>
            {/each}
          </tr>
        </thead>
        <tbody>
          {#each rows as row (row.id)}
            <tr>
              <td>
                <button
                  type="button"
                  class="member-cell-btn"
                  onclick={() => desktopStore.openMember(row.id)}
                  title={`Buka buku iuran ${row.name}`}
                >
                  <span class="member-cell-name">{row.name}</span>
                  <span class="member-cell-sub" class:overdue={row.chipClass === 'amber'}>
                    {row.chipText}
                  </span>
                </button>
              </td>
              {#each row.cells as cell (cell.idx)}
                <td>
                  <button
                    type="button"
                    class={`dues-cell-btn ${cellStatusClass(cell.status)}`}
                    disabled={cell.status === 'Libur'}
                    title={cell.title}
                    onclick={() => onCellClick(row.id, cell)}
                  >
                    {#if cell.status === 'Lunas'}
                      <i class="ph-bold ph-check" aria-hidden="true"></i>
                      <span>Lunas</span>
                    {:else if cell.status === 'Sebagian'}
                      <span class="money-sensitive">{cell.paidAmountText}</span>
                    {:else if cell.status === 'Libur'}
                      <span>—</span>
                    {:else}
                      <span>{cell.status}</span>
                    {/if}
                  </button>
                </td>
              {/each}
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>
