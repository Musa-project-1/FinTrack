<script lang="ts">
  import {
    buildMonthlyCashReport,
    getAvailableReportMonths,
  } from 'finkas/core/cash-report';
  import { billingPeriod } from 'finkas/core/dues';
  import { formatRp } from 'finkas/core/utils';
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import { desktopStore } from '../lib/desktop-store.svelte';
  import {
    exportMonthlyCashReportCsv,
    printMonthlyCashReport,
  } from '../lib/ledger-exports';

  const defaultMonth = () => {
    const p = billingPeriod(new Date());
    return `${p.year}-${String(p.monthIndex + 1).padStart(2, '0')}`;
  };

  let selectedMonth = $state(defaultMonth());

  let currentAppState = $derived({
    anggota: appStore.anggota,
    kategori: appStore.kategori,
    transaksi: appStore.transaksi,
  });

  let availableMonths = $derived(getAvailableReportMonths(currentAppState));

  let report = $derived.by(() => {
    try {
      return buildMonthlyCashReport(currentAppState, selectedMonth);
    } catch {
      return buildMonthlyCashReport(currentAppState, defaultMonth());
    }
  });
</script>

<div class="toolbar-row">
  <div class="toolbar-left">
    <h2 style="font-size: 16px; font-weight: 800;">Laporan Kas Bulanan (WIB)</h2>
    <input
      type="month"
      class="desk-input tabular"
      aria-label="Pilih Bulan Laporan Kas"
      bind:value={selectedMonth}
    />
    {#if availableMonths.length > 0}
      <div style="display: flex; align-items: center; gap: 4px; flex-wrap: wrap;">
        {#each availableMonths.slice(0, 5) as ym (ym)}
          <button
            type="button"
            class="pill-btn tabular"
            class:active={selectedMonth === ym}
            onclick={() => { selectedMonth = ym; }}
          >
            {ym}
          </button>
        {/each}
      </div>
    {/if}
  </div>

  <div class="toolbar-right">
    <button
      type="button"
      class="btn btn-sm"
      disabled={report.hasErrors}
      title={report.hasErrors ? 'Ekspor diblokir karena terdapat data transaksi invalid' : 'Ekspor Buku Kas ke CSV'}
      onclick={() => exportMonthlyCashReportCsv(report)}
    >
      <i class="ph ph-file-csv" aria-hidden="true"></i>
      <span>Ekspor CSV</span>
    </button>
    <button
      type="button"
      class="btn btn-sm btn-primary"
      disabled={report.hasErrors}
      title={report.hasErrors ? 'Cetak diblokir karena terdapat data transaksi invalid' : 'Cetak Laporan Buku Kas'}
      onclick={() => printMonthlyCashReport(report)}
    >
      <i class="ph ph-printer" aria-hidden="true"></i>
      <span>Cetak Laporan</span>
    </button>
  </div>
</div>

{#if report.hasErrors}
  <div
    class="desk-card"
    role="alert"
    style="border-color: var(--danger-border); background: var(--danger-bg); display: flex; flex-direction: column; gap: 8px;"
  >
    <div style="display: flex; align-items: center; gap: 8px; color: var(--danger); font-weight: 800; font-size: 13.5px;">
      <i class="ph-fill ph-warning-octagon" style="font-size: 18px;" aria-hidden="true"></i>
      <span>
        Ditemukan {report.invalidTransactions.length} transaksi invalid — Ekspor CSV &amp; Cetak diblokir demi integritas pembukuan
      </span>
    </div>
    <ul style="margin: 0 0 0 18px; font-size: 12.5px; color: var(--text-main); display: flex; flex-direction: column; gap: 4px;">
      {#each report.invalidTransactions as bad (bad.id)}
        <li>
          <span class="tabular" style="font-weight: 700;">{bad.id}</span>: {bad.reason}
        </li>
      {/each}
    </ul>
  </div>
{/if}

<section class="kpi-grid-4" aria-label="Ringkasan Buku Kas Bulanan">
  <div class="kpi-card">
    <div class="kpi-label"><span>Saldo Awal</span></div>
    <div class="kpi-value money-sensitive" style="font-size: 19px;">{formatRp(report.openingBalance)}</div>
    <div class="kpi-sub">Sebelum {report.month}</div>
  </div>
  <div class="kpi-card">
    <div class="kpi-label"><span>Pemasukan</span></div>
    <div class="kpi-value inflow money-sensitive" style="font-size: 19px;">+{formatRp(report.income)}</div>
    <div class="kpi-sub">Periode {report.month}</div>
  </div>
  <div class="kpi-card">
    <div class="kpi-label"><span>Pengeluaran</span></div>
    <div class="kpi-value money-sensitive" style="font-size: 19px;">−{formatRp(report.expense)}</div>
    <div class="kpi-sub">Periode {report.month}</div>
  </div>
  <div class="kpi-card hero">
    <div class="kpi-label"><span>Saldo Akhir</span></div>
    <div class="kpi-value money-sensitive" style="font-size: 19px;">{formatRp(report.closingBalance)}</div>
    <div class="kpi-sub tabular">{report.details.length} transaksi sah</div>
  </div>
</section>

<div class="table-shell">
  {#if report.details.length === 0}
    <div style="padding: 36px 16px; text-align: center; color: var(--text-muted); font-size: 13px;">
      Tidak ada transaksi tercatat pada periode {report.month} (WIB).
    </div>
  {:else}
    <div class="table-scroll" style="max-height: calc(100vh - 340px);">
      <table class="ledger-table" aria-label={`Detail Buku Kas ${report.month}`}>
        <thead>
          <tr>
            <th style="width: 44px; text-align: center;">No</th>
            <th style="width: 145px;">Waktu (WIB)</th>
            <th style="width: 110px;">ID</th>
            <th>Kategori &amp; Keterangan</th>
            <th style="width: 145px;">Anggota</th>
            <th class="num" style="width: 125px;">Masuk</th>
            <th class="num" style="width: 125px;">Keluar</th>
            <th class="num" style="width: 135px;">Saldo</th>
          </tr>
        </thead>
        <tbody>
          {#each report.details as item, idx (item.id)}
            <tr onclick={() => desktopStore.openReceipt(item.id)}>
              <td class="tabular" style="text-align: center; color: var(--text-faint);">{idx + 1}</td>
              <td class="tabular" style="white-space: nowrap;">
                <div>{item.dateStr}</div>
                <div style="font-size: 11px; color: var(--text-faint);">{item.timeStr} WIB</div>
              </td>
              <td class="tabular" style="font-size: 11.5px; color: var(--text-muted);">{item.id}</td>
              <td>
                <div style="font-weight: 700;">{item.kategoriNama}</div>
                {#if item.keterangan}
                  <div style="font-size: 12px; color: var(--text-muted);">{item.keterangan}</div>
                {/if}
              </td>
              <td style="color: var(--text-muted);">{item.anggotaNama}</td>
              <td class="num">
                {#if item.type === 'Masuk'}
                  <span class="amt-inflow money-sensitive">+{formatRp(item.nominal)}</span>
                {:else}
                  <span style="color: var(--text-faint);">—</span>
                {/if}
              </td>
              <td class="num">
                {#if item.type === 'Keluar'}
                  <span class="amt-outflow money-sensitive">−{formatRp(item.nominal)}</span>
                {:else}
                  <span style="color: var(--text-faint);">—</span>
                {/if}
              </td>
              <td class="num tabular money-sensitive" style="font-weight: 700;">
                {formatRp(item.balance)}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</div>
