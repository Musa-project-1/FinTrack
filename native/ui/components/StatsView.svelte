<script lang="ts">
  import { billingPeriod } from 'finkas/core/dues';
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import { computeStatsViewModel } from '../../../src/svelte/stores/stats-model';
  import { desktopStore } from '../lib/desktop-store.svelte';

  let selectedMonth = $state(billingPeriod().monthIndex);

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
      const d = new Date(trx.Timestamp);
      if (Number.isFinite(d.valueOf())) {
        const y = billingPeriod(d).year;
        if (y >= 2020 && y <= 2100) set.add(y);
      }
    }
    return [...set].sort((a, b) => b - a);
  });

  let vm = $derived(
    computeStatsViewModel(currentAppState, {
      activeYear: desktopStore.selectedYear,
      selectedMonth,
    })
  );

  let activeMonthData = $derived(vm.months[selectedMonth] ?? vm.months[0]);
</script>

<div class="toolbar-row">
  <div class="toolbar-left">
    <h2 style="font-size: 16px; font-weight: 800;">Arus Kas &amp; Kepatuhan {desktopStore.selectedYear}</h2>
    <select
      class="desk-select tabular"
      aria-label="Pilih Tahun Statistik"
      value={desktopStore.selectedYear}
      onchange={(e) => desktopStore.setYear(Number(e.currentTarget.value))}
    >
      {#each yearOptions as yr (yr)}
        <option value={yr}>{yr}</option>
      {/each}
    </select>
  </div>

  {#if activeMonthData}
    <div class="toolbar-right" style="gap: 10px;">
      <span class="chip tabular">{activeMonthData.label} (WIB)</span>
      <span class="amt-inflow money-sensitive">+{activeMonthData.inText}</span>
      <span class="amt-outflow money-sensitive">−{activeMonthData.outText}</span>
      <span class="chip tabular money-sensitive">Saldo: {activeMonthData.runText}</span>
    </div>
  {/if}
</div>

<div class="desk-card" style="display: flex; flex-direction: column; gap: 14px;">
  <div style="display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: 8px;">
    <span class="insp-section-title">Grafik 12 Bulan (Masuk, Keluar, &amp; Saldo Berjalan)</span>
    <div style="display: flex; align-items: center; gap: 14px; font-size: 12px; color: var(--text-muted);">
      <span style="display: inline-flex; align-items: center; gap: 5px;">
        <span style="width: 10px; height: 10px; border-radius: 3px; background: var(--income);"></span>
        Pemasukan
      </span>
      <span style="display: inline-flex; align-items: center; gap: 5px;">
        <span style="width: 10px; height: 10px; border-radius: 3px; background: var(--text-muted);"></span>
        Pengeluaran
      </span>
      <span style="display: inline-flex; align-items: center; gap: 5px;">
        <span style="width: 12px; height: 2px; background: var(--accent);"></span>
        Saldo Berjalan
      </span>
    </div>
  </div>

  <svg
    viewBox="0 0 720 250"
    style="width: 100%; height: auto; max-height: 290px; display: block; overflow: visible;"
    role="img"
    aria-label={`Grafik Arus Kas Bulanan Tahun ${desktopStore.selectedYear}`}
  >
    {#each vm.gridLines as line (line.y)}
      <line
        x1="44"
        y1={line.y}
        x2="704"
        y2={line.y}
        stroke="var(--border)"
        stroke-dasharray={line.dashed ? '3 3' : undefined}
        stroke-width="1"
      />
      <text
        x="38"
        y={line.y + 4}
        text-anchor="end"
        fill="var(--text-faint)"
        font-size="10"
        font-family="var(--font-mono)"
      >
        {line.tickLabel}
      </text>
    {/each}

    {#each vm.months as m (m.index)}
      <rect
        x={m.barInX}
        y={m.barInY}
        width="10"
        height={m.barInH}
        rx="3"
        fill="var(--income)"
        opacity={selectedMonth === m.index ? 1 : 0.72}
      />
      <rect
        x={m.barOutX}
        y={m.barOutY}
        width="10"
        height={m.barOutH}
        rx="3"
        fill="var(--text-muted)"
        opacity={selectedMonth === m.index ? 0.95 : 0.45}
      />
      <text
        x={m.cx}
        y="236"
        text-anchor="middle"
        fill={selectedMonth === m.index ? 'var(--accent)' : 'var(--text-muted)'}
        font-size="10.5"
        font-weight={selectedMonth === m.index ? '700' : '500'}
        font-family="var(--font-mono)"
      >
        {m.shortName}
      </text>
    {/each}

    {#if vm.curvePath}
      <path d={vm.curvePath} fill="none" stroke="var(--accent)" stroke-width="2.2" stroke-linecap="round" />
    {/if}

    {#each vm.months as m (m.index)}
      <circle
        cx={m.dotX}
        cy={m.dotY}
        r={selectedMonth === m.index ? 5 : 3}
        fill={selectedMonth === m.index ? 'var(--accent)' : 'var(--surface)'}
        stroke="var(--accent)"
        stroke-width="2"
      />
      <!-- Interactive hit area -->
      <rect
        x={m.hitX}
        y={m.hitY}
        width={m.hitW}
        height={m.hitH + 26}
        fill="transparent"
        style="cursor: pointer;"
        role="button"
        tabindex="0"
        aria-label={`${m.label}: Masuk ${m.inText}, Keluar ${m.outText}, Saldo ${m.runText}`}
        onmouseenter={() => { selectedMonth = m.index; }}
        onclick={() => { selectedMonth = m.index; }}
        onkeydown={(e) => {
          if (e.key === 'Enter' || e.key === ' ') {
            e.preventDefault();
            selectedMonth = m.index;
          }
        }}
      />
    {/each}
  </svg>
</div>

<div class="desk-card" style="display: flex; flex-direction: column; gap: 12px;">
  <span class="insp-section-title">Kepatuhan Iuran &amp; Distribusi Pengeluaran</span>
  <div style="display: flex; flex-direction: column; gap: 11px;">
    {#each vm.breakdownRows as row (row.label)}
      <div style="display: flex; flex-direction: column; gap: 5px;">
        <div style="display: flex; align-items: center; justify-content: space-between; gap: 10px; font-size: 13px;">
          <span style="font-weight: 700; color: var(--text-main);">{row.label}</span>
          <span class={row.paid ? 'amt-inflow tabular' : 'amt-outflow tabular money-sensitive'}>
            {row.metricText}
          </span>
        </div>
        <div style="height: 8px; border-radius: 999px; background: var(--surface-2); overflow: hidden; border: 1px solid var(--border);">
          <div
            style={`height: 100%; width: ${row.width}%; border-radius: 999px; background: ${row.paid ? 'var(--income)' : 'var(--accent)'}; transition: width 240ms ease;`}
          ></div>
        </div>
      </div>
    {/each}
  </div>
</div>
