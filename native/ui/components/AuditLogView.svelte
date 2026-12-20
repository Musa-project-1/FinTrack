<script lang="ts">
  import { onMount } from 'svelte';
  import { fetchAuditLogApi } from 'finkas/core/api';
  import { getActiveGroupId } from 'finkas/core/state';
  import { AUDIT_ACTION_LABELS } from '../../../src/svelte/handlers/audit-log';
  import { appStore } from '../../../src/svelte/stores/app.svelte';

  interface AuditEntry {
    Aksi: string;
    Detail?: string;
    Timestamp: string;
  }

  type AuditCat = 'all' | 'transaksi' | 'master' | 'akses' | 'grup';

  const CATEGORIES: Array<{ key: AuditCat; label: string }> = [
    { key: 'all', label: 'Semua' },
    { key: 'transaksi', label: 'Transaksi' },
    { key: 'master', label: 'Data Master' },
    { key: 'akses', label: 'Keamanan & Akses' },
    { key: 'grup', label: 'Grup & Backup' },
  ];

  let entries = $state<AuditEntry[]>([]);
  let loading = $state(false);
  let errorMsg = $state('');
  let category = $state<AuditCat>('all');
  let search = $state('');
  let requestSeq = 0;

  const formatWib = (ts: string) => {
    const d = new Date(ts);
    if (!Number.isFinite(d.valueOf())) return ts || '—';
    return `${d.toLocaleString('id-ID', {
      timeZone: 'Asia/Jakarta',
      day: '2-digit',
      month: 'short',
      year: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
    })} WIB`;
  };

  const getMeta = (aksi: string) =>
    Object.hasOwn(AUDIT_ACTION_LABELS, aksi)
      ? AUDIT_ACTION_LABELS[aksi]
      : { label: aksi || 'AKSI', tone: 'neutral' as const, cat: 'grup', icon: 'ph-activity', color: 'var(--text-muted)' };

  const badgeClass = (tone: string) => {
    if (tone === 'danger') return 'chip danger';
    if (tone === 'warning') return 'chip warn';
    if (tone === 'accent') return 'chip paid';
    return 'chip';
  };

  const loadAudit = async () => {
    if (!appStore.isSuperAdminView || !getActiveGroupId()) {
      entries = [];
      return;
    }
    const seq = ++requestSeq;
    loading = true;
    errorMsg = '';
    try {
      const res = await fetchAuditLogApi();
      if (seq !== requestSeq) return;
      if (!res || !res.status) {
        entries = [];
        errorMsg = res?.message || 'Gagal memuat riwayat audit dari server.';
        return;
      }
      entries = (res.data?.log || []) as AuditEntry[];
    } catch {
      if (seq !== requestSeq) return;
      entries = [];
      errorMsg = 'Tidak dapat terhubung ke server untuk membaca audit log.';
    } finally {
      if (seq === requestSeq) loading = false;
    }
  };

  let filtered = $derived.by(() => {
    const q = search.trim().toLowerCase();
    return entries.filter((entry) => {
      const meta = getMeta(entry.Aksi);
      if (category !== 'all' && meta.cat !== category) return false;
      if (!q) return true;
      return `${meta.label} ${entry.Aksi} ${entry.Detail || ''} ${formatWib(entry.Timestamp)}`
        .toLowerCase()
        .includes(q);
    });
  });

  onMount(() => {
    void loadAudit();
    const onGroupChanged = () => {
      void loadAudit();
    };
    window.addEventListener('finkas:group-changed', onGroupChanged);
    return () => {
      requestSeq += 1;
      window.removeEventListener('finkas:group-changed', onGroupChanged);
    };
  });
</script>

{#if !appStore.isSuperAdminView}
  <div class="empty-state">
    <i class="ph-duotone ph-shield-warning" aria-hidden="true"></i>
    <h3>Khusus Super Admin</h3>
    <p>Riwayat aktivitas keamanan dan audit log lintas grup hanya dapat diakses oleh akun Super Admin.</p>
  </div>
{:else}
  <div class="toolbar-row">
    <div class="toolbar-left">
      <h2 style="font-size: 16px; font-weight: 800;">Audit Log</h2>
      <span class="chip tabular">
        {filtered.length === entries.length ? `${entries.length} entri` : `${filtered.length} / ${entries.length} entri`}
      </span>
    </div>

    <div class="toolbar-right">
      <div class="search-wrap">
        <i class="ph ph-magnifying-glass" aria-hidden="true"></i>
        <input
          type="search"
          class="desk-input"
          placeholder="Cari aksi atau detail…"
          aria-label="Cari di Audit Log"
          bind:value={search}
        />
      </div>
      <button type="button" class="btn btn-sm" disabled={loading} onclick={loadAudit}>
        <i class={loading ? 'ph ph-spinner-gap ph-spin' : 'ph ph-arrows-clockwise'} aria-hidden="true"></i>
        <span>Muat Ulang</span>
      </button>
    </div>
  </div>

  <div class="pill-group" role="tablist" aria-label="Filter Kategori Audit" style="width: fit-content; flex-wrap: wrap;">
    {#each CATEGORIES as cat (cat.key)}
      <button
        type="button"
        class="pill-btn"
        class:active={category === cat.key}
        role="tab"
        aria-selected={category === cat.key}
        onclick={() => { category = cat.key; }}
      >
        {cat.label}
      </button>
    {/each}
  </div>

  <div class="table-shell">
    {#if loading && entries.length === 0}
      <div class="table-empty-msg">Memuat riwayat aktivitas keamanan…</div>
    {:else if errorMsg}
      <div class="table-empty-msg" style="color: var(--danger);">{errorMsg}</div>
    {:else if filtered.length === 0}
      <div class="table-empty-msg">Tidak ada entri audit yang sesuai dengan filter saat ini.</div>
    {:else}
      <div class="table-scroll">
        <table class="ledger-table" aria-label="Tabel Audit Log">
          <thead>
            <tr>
              <th style="width: 190px;">Waktu (WIB)</th>
              <th style="width: 190px;">Aktivitas</th>
              <th>Detail</th>
            </tr>
          </thead>
          <tbody>
            {#each filtered as entry, idx (`${idx}-${entry.Timestamp}-${entry.Aksi}`)}
              {@const meta = getMeta(entry.Aksi)}
              <tr class="no-row-pointer">
                <td class="tabular" style="font-size: 12px; color: var(--text-muted); white-space: nowrap;">
                  {formatWib(entry.Timestamp)}
                </td>
                <td>
                  <span class={badgeClass(meta.tone)}>
                    <i class={`ph ${meta.icon}`} aria-hidden="true"></i>
                    <span>{meta.label}</span>
                  </span>
                </td>
                <td style="color: var(--text-main); word-break: break-word;">
                  {entry.Detail || '—'}
                </td>
              </tr>
            {/each}
          </tbody>
        </table>
      </div>
    {/if}
  </div>
{/if}
