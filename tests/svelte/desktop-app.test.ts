import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const GROUP_A = { id: 'kas-a', nama: 'Kas Alpha' };
const GROUP_B = { id: 'kas-b', nama: 'Kas Beta' };

const SAMPLE_ANGGOTA = [
  {
    ID_Anggota: 'ANG-1',
    Nama_Anggota: 'Budi Santoso',
    Nomor_WA: '6281234567890',
    Status_Aktif: 'Aktif' as const,
    Tanggal_Gabung: '2025-11-01T00:00:00.000Z',
    groupId: 'kas-a',
  },
  {
    ID_Anggota: 'ANG-2',
    Nama_Anggota: 'Siti Aminah',
    Nomor_WA: '6289876543210',
    Status_Aktif: 'Aktif' as const,
    Tanggal_Gabung: '2025-11-01T00:00:00.000Z',
    groupId: 'kas-a',
  },
];

const SAMPLE_KATEGORI = [
  { ID_Kategori: 'KAT-M1', Nama_Kategori: 'Iuran Bulanan', Tipe: 'Masuk' as const, groupId: 'kas-a' },
  { ID_Kategori: 'KAT-K1', Nama_Kategori: 'Operasional', Tipe: 'Keluar' as const, groupId: 'kas-a' },
];

const SAMPLE_TRANSAKSI = [
  {
    ID_Transaksi: 'TRX-1',
    Timestamp: '2026-01-10T05:00:00.000Z',
    Tipe_Arus: 'Masuk' as const,
    ID_Kategori: 'KAT-M1',
    ID_Anggota: 'ANG-1',
    Bulan_Iuran: 'Januari',
    Tahun_Iuran: '2026',
    Nominal: 10000,
    Keterangan: 'Iuran Januari Budi',
    groupId: 'kas-a',
  },
];

const collectSourceFiles = (dir: string): string[] => {
  const out: string[] = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    const st = statSync(full);
    if (st.isDirectory()) out.push(...collectSourceFiles(full));
    else if (/\.(ts|js|svelte|mjs|cjs)$/.test(entry)) out.push(full);
  }
  return out;
};

describe('Finkas Native Desktop Workspace (v1.2.0)', () => {
  let target: HTMLDivElement;
  let mounted: Record<string, unknown> | null = null;
  let svelteUnmount: ((comp: Record<string, unknown>) => Promise<void> | void) | null = null;
  let svelteFlushSync: (() => void) | null = null;
  let invokedCalls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
  let vaultStore: Map<string, string>;
  let eventHandlers: Map<string, (payload: unknown) => void>;

  const installTauriMock = (opts?: {
    adminSession?: string;
    adminRole?: 'admin' | 'superadmin';
    groupSessions?: Record<string, string>;
    withInvalidTrx?: boolean;
    offlineItems?: Array<{ id: number; payload: Record<string, unknown>; queuedAt: string }>;
    onApiPost?: (endpoint: string, body: Record<string, unknown>) => Promise<unknown> | unknown;
  }) => {
    invokedCalls = [];
    eventHandlers = new Map();
    vaultStore = new Map<string, string>();
    if (opts?.adminSession) {
      vaultStore.set('admin_session', opts.adminSession);
      vaultStore.set('admin_role', opts.adminRole || 'admin');
      vaultStore.set('admin_email', 'admin@finkas.test');
    }
    if (opts?.groupSessions) {
      vaultStore.set('group_sessions', JSON.stringify(opts.groupSessions));
    }
    const queueRows = opts?.offlineItems ? [...opts.offlineItems] : [];

    let nextCallbackId = 1;
    const callbacks = new Map<number, (event: { payload: unknown }) => void>();

    const txRows = opts?.withInvalidTrx
      ? [
          ...SAMPLE_TRANSAKSI.map((t) => ({ ...t })),
          {
            ID_Transaksi: 'TRX-BAD',
            Timestamp: 'not-a-valid-date',
            Tipe_Arus: 'Masuk',
            ID_Kategori: 'KAT-M1',
            ID_Anggota: 'ANG-2',
            Bulan_Iuran: 'Februari',
            Tahun_Iuran: '2026',
            Nominal: -5000,
            Keterangan: 'Transaksi Rusak',
            groupId: 'kas-a',
          },
        ]
      : SAMPLE_TRANSAKSI.map((t) => ({ ...t }));

    (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {
      transformCallback(cb: (event: { payload: unknown }) => void) {
        const id = nextCallbackId++;
        callbacks.set(id, cb);
        return id;
      },
      unregisterCallback(id: number) {
        callbacks.delete(id);
      },
      async invoke(cmd: string, args?: Record<string, unknown>) {
        invokedCalls.push({ cmd, args });
        if (cmd === 'plugin:event|listen') {
          const eventName = String(args?.event || '');
          const cbId = Number(args?.handler);
          const fn = callbacks.get(cbId);
          if (fn) eventHandlers.set(eventName, (payload) => fn({ payload }));
          return cbId;
        }
        if (cmd === 'plugin:event|unlisten') {
          return null;
        }
        if (cmd === 'finkas_runtime_info') {
          return {
            platform: 'windows',
            version: '1.2.0',
            apiBaseUrl: 'https://finkas.vercel.app',
            publicOrigin: 'https://finkas.vercel.app',
            isDesktop: true,
            vaultMode: 'os-keyring',
            updaterSigned: true,
          };
        }
        if (cmd === 'finkas_vault_get') {
          const key = String(args?.key || '');
          return vaultStore.get(key) ?? null;
        }
        if (cmd === 'finkas_vault_set') {
          vaultStore.set(String(args?.key || ''), String(args?.value ?? ''));
          return null;
        }
        if (cmd === 'finkas_vault_delete') {
          vaultStore.delete(String(args?.key || ''));
          return null;
        }
        if (cmd === 'finkas_confirm') {
          return true;
        }
        if (cmd === 'finkas_offline_list') {
          return [...queueRows];
        }
        if (cmd === 'finkas_offline_delete') {
          const id = Number(args?.id);
          const idx = queueRows.findIndex((r) => r.id === id);
          if (idx !== -1) queueRows.splice(idx, 1);
          return null;
        }
        if (cmd === 'finkas_auto_backup_get_config') {
          return {
            enabled: true,
            folder: 'C:\\Users\\Test\\FinkasBackups',
            intervalHours: 12,
            maxFiles: 15,
            lastBackupAtByGroup: { 'kas-a': '2026-01-15T03:00:00.000Z' },
          };
        }
        if (cmd === 'finkas_set_window_title') {
          return null;
        }
        if (cmd === 'finkas_api_post') {
          const endpoint = String(args?.endpoint || '');
          const body = (args?.body || {}) as Record<string, unknown>;
          if (opts?.onApiPost) {
            const custom = await opts.onApiPost(endpoint, body);
            if (custom !== undefined) return custom;
          }
          const action = String(body.action || '');
          if (endpoint === '/api/data' && action === 'groups') {
            return { reachable: true, response: { status: true, httpStatus: 200, data: { groups: [GROUP_A, GROUP_B] } } };
          }
          if (endpoint === '/api/data' && action === 'read') {
            return {
              reachable: true,
              response: {
                status: true,
                httpStatus: 200,
                groupId: String(body.groupId || 'kas-a'),
                data: {
                  anggota: SAMPLE_ANGGOTA.map((a) => ({ ...a })),
                  kategori: SAMPLE_KATEGORI.map((k) => ({ ...k })),
                  transaksi: txRows,
                  settings: { skippedMonths: [], kasStart: '11-2025', paymentAccount: null },
                  updatedAt: '2026-01-15T03:00:00.000Z',
                },
              },
            };
          }
          if (endpoint === '/api/data' && action === 'tambahTransaksi') {
            const df = (body.dataForm || {}) as Record<string, unknown>;
            return {
              reachable: true,
              response: {
                status: true,
                httpStatus: 200,
                data: {
                  transaction: {
                    ID_Transaksi: 'TRX-NEW-1',
                    Timestamp: new Date().toISOString(),
                    Tipe_Arus: 'Masuk',
                    ID_Kategori: String(df.idKategori || 'KAT-M1'),
                    ID_Anggota: String(df.idAnggota || 'ANG-2'),
                    Bulan_Iuran: String(df.bulanIuran || 'Februari'),
                    Tahun_Iuran: String(df.tahunIuran || '2026'),
                    Nominal: Number(df.nominal || 10000),
                    Keterangan: String(df.keterangan || 'Iuran Anggota'),
                    groupId: 'kas-a',
                  },
                },
              },
            };
          }
          if (endpoint === '/api/data' && action === 'checkUpdate') {
            return { reachable: true, response: { status: true, httpStatus: 200, data: { hasUpdate: false, updatedAt: '2026-01-15T03:00:00.000Z' } } };
          }
          return { reachable: true, response: { status: true, httpStatus: 200, data: {} } };
        }
        return null;
      },
    };
  };

  const waitTick = async (ms = 20) => {
    await new Promise((r) => setTimeout(r, ms));
    svelteFlushSync?.();
  };

  beforeEach(() => {
    vi.resetModules();
    svelteUnmount = null;
    svelteFlushSync = null;
    localStorage.clear();
    document.body.innerHTML = '';
    document.body.className = '';
    target = document.createElement('div');
    const toast = document.createElement('div');
    toast.id = 'toast-container';
    document.body.append(target, toast);
  });

  afterEach(async () => {
    if (mounted && svelteUnmount) {
      await svelteUnmount(mounted);
      mounted = null;
    }
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__;
  });

  it('mounts 4-zone shell, handles unlocked vs locked group switching, QuickPay, Receipt, Cash Report block, Command Palette, and Settings auto-backup', async () => {
    localStorage.setItem('finkas_active_group', 'kas-a');
    localStorage.setItem('finkas_active_group_name', 'Kas Alpha');
    installTauriMock({
      adminSession: 'tok-admin-1',
      groupSessions: { 'kas-a': 'tok-group-a' },
    });

    const [{ flushSync, mount, unmount }, { default: DesktopApp }, { desktopStore }] = await Promise.all([
      import('svelte'),
      import('../../native/ui/DesktopApp.svelte'),
      import('../../native/ui/lib/desktop-store.svelte'),
    ]);
    svelteUnmount = unmount;
    svelteFlushSync = flushSync;

    mounted = mount(DesktopApp, { target });
    await waitTick(60);

    // 4-zone shell present
    expect(target.querySelector('.desk-sidebar')).not.toBeNull();
    expect(target.querySelector('.desk-topbar')).not.toBeNull();
    expect(target.querySelector('.desk-canvas')).not.toBeNull();
    expect(target.querySelector('.desk-statusbar')).not.toBeNull();

    // Unlocked group A loads automatically; clicking locked group B opens 4-digit PIN dialog
    const groupButtons = Array.from(target.querySelectorAll('.desk-sidebar .sb-item'));
    const lockedBtn = groupButtons.find((el) => el.textContent?.includes('Kas Beta')) as HTMLButtonElement | undefined;
    expect(lockedBtn).toBeDefined();
    lockedBtn!.click();
    await waitTick(30);
    expect(desktopStore.authModal.kind).toBe('group-pin');
    const pinInput = target.querySelector('input[placeholder="••••"]') as HTMLInputElement | null;
    expect(pinInput).not.toBeNull();
    desktopStore.closeAuthModal();
    flushSync();

    // Dues Matrix click -> Member Inspector -> Inline QuickPay dispatches finkas_api_post with operationId
    desktopStore.setYear(2026);
    flushSync();
    const memberBtn = Array.from(target.querySelectorAll('.member-cell-btn')).find((el) =>
      el.textContent?.includes('Siti Aminah')
    ) as HTMLButtonElement | undefined;
    expect(memberBtn).toBeDefined();
    memberBtn!.click();
    await waitTick(30);

    // Wait for inspector in member mode
    expect(target.querySelector('.desk-inspector')).not.toBeNull();
    expect(target.querySelector('.desk-inspector')?.textContent).toContain('Buku Iuran Anggota');

    const febBtn = Array.from(target.querySelectorAll('.month-mini-btn')).find((el) =>
      el.textContent?.includes('Feb')
    ) as HTMLButtonElement | undefined;
    if (febBtn && !febBtn.disabled) {
      febBtn.click();
      await waitTick(20);
    }

    const qpForm = target.querySelector('.desk-inspector form.insp-section') as HTMLFormElement | null;
    expect(qpForm).not.toBeNull();
    qpForm!.dispatchEvent(new SubmitEvent('submit', { bubbles: true, cancelable: true }));
    await waitTick(50);

    const txCall = invokedCalls.find((c) => {
      if (c.cmd !== 'finkas_api_post') return false;
      const body = c.args?.body as Record<string, unknown> | undefined;
      return body?.action === 'tambahTransaksi';
    });
    expect(txCall).toBeDefined();
    const txBody = txCall!.args!.body as Record<string, unknown>;
    expect(typeof txBody.operationId).toBe('string');
    expect((txBody.operationId as string).startsWith('OP-')).toBe(true);

    // History Ledger row click -> Receipt Inspector
    desktopStore.setView('history');
    await waitTick(30);
    const firstRow = target.querySelector('.ledger-table tbody tr') as HTMLTableRowElement | null;
    expect(firstRow).not.toBeNull();
    firstRow!.click();
    await waitTick(20);
    expect(target.querySelector('.desk-inspector')?.textContent).toContain('Struk Digital');

    // Command Palette (Ctrl+K) opens & filters
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'k', ctrlKey: true, bubbles: true }));
    await waitTick(20);
    const cmdInput = target.querySelector('.cmd-dialog input') as HTMLInputElement | null;
    expect(cmdInput).not.toBeNull();
    cmdInput!.value = 'Budi';
    cmdInput!.dispatchEvent(new Event('input', { bubbles: true }));
    await waitTick(20);
    expect(target.querySelector('.cmd-list')?.textContent).toContain('Budi Santoso');
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
    await waitTick(20);

    // SettingsView loads Auto-Backup config from finkas_auto_backup_get_config
    desktopStore.setView('settings');
    await waitTick(50);
    const abCall = invokedCalls.find((c) => c.cmd === 'finkas_auto_backup_get_config');
    expect(abCall).toBeDefined();
    const folderInput = target.querySelector('#ab-folder-path') as HTMLInputElement | null;
    expect(folderInput?.value).toBe('C:\\Users\\Test\\FinkasBackups');

    // Auto-Privacy on Blur respects manual privacy preference
    desktopStore.togglePrivacy(false);
    desktopStore.setAutoPrivacyBlur(true);
    const focusHandler = eventHandlers.get('finkas-window-focus');
    expect(focusHandler).toBeDefined();
    focusHandler!(false);
    expect(desktopStore.privacyMode).toBe(true);
    expect(localStorage.getItem('finkas_privacy_mode')).toBe('off');
    focusHandler!(true);
    expect(desktopStore.privacyMode).toBe(false);
  });

  it('blocks Cash Report CSV export and Print when invalid transactions exist', async () => {
    localStorage.setItem('finkas_active_group', 'kas-a');
    localStorage.setItem('finkas_active_group_name', 'Kas Alpha');
    installTauriMock({
      groupSessions: { 'kas-a': 'tok-group-a' },
      withInvalidTrx: true,
    });

    const [{ flushSync, mount, unmount }, { default: DesktopApp }, { desktopStore }] = await Promise.all([
      import('svelte'),
      import('../../native/ui/DesktopApp.svelte'),
      import('../../native/ui/lib/desktop-store.svelte'),
    ]);
    svelteUnmount = unmount;
    svelteFlushSync = flushSync;

    mounted = mount(DesktopApp, { target });
    await waitTick(60);

    desktopStore.setView('cash-report');
    await waitTick(40);

    const alertBanner = target.querySelector('[role="alert"]');
    expect(alertBanner?.textContent).toContain('Ekspor CSV & Cetak diblokir');

    const buttons = Array.from(target.querySelectorAll('.toolbar-right button')) as HTMLButtonElement[];
    const csvBtn = buttons.find((b) => b.textContent?.includes('Ekspor CSV'));
    const printBtn = buttons.find((b) => b.textContent?.includes('Cetak Laporan'));
    expect(csvBtn?.disabled).toBe(true);
    expect(printBtn?.disabled).toBe(true);
  });

  it('MasterView sends id for hapusAnggota/hapusKategori and parses nested { data: { groups } } for Super Admin', async () => {
    localStorage.setItem('finkas_active_group', 'kas-a');
    localStorage.setItem('finkas_active_group_name', 'Kas Alpha');
    installTauriMock({
      adminSession: 'tok-super-1',
      adminRole: 'superadmin',
      groupSessions: { 'kas-a': 'tok-group-a' },
      onApiPost(endpoint, body) {
        if (endpoint === '/api/create-group' && body.action === 'list') {
          return {
            reachable: true,
            response: {
              status: true,
              httpStatus: 200,
              data: {
                groups: [
                  { id: 'utama', nama: 'Kas Utama' },
                  { id: 'kas-a', nama: 'Kas Alpha' },
                  { id: 'kas-c', nama: 'Kas Gamma' },
                ],
              },
            },
          };
        }
        if (endpoint === '/api/login-google' && body.action === 'list') {
          return {
            reachable: true,
            response: {
              status: true,
              httpStatus: 200,
              data: [{ email: 'root@finkas.test', isPrimary: true }],
            },
          };
        }
        return undefined;
      },
    });

    const [{ flushSync, mount, unmount }, { default: DesktopApp }, { desktopStore }] = await Promise.all([
      import('svelte'),
      import('../../native/ui/DesktopApp.svelte'),
      import('../../native/ui/lib/desktop-store.svelte'),
    ]);
    svelteUnmount = unmount;
    svelteFlushSync = flushSync;

    mounted = mount(DesktopApp, { target });
    await waitTick(60);

    desktopStore.setView('master');
    await waitTick(40);

    // Delete member ANG-1 -> must include id: 'ANG-1'
    const budiRow = Array.from(target.querySelectorAll('table[aria-label="Daftar Master Anggota"] tbody tr')).find((tr) =>
      tr.textContent?.includes('Budi Santoso')
    );
    expect(budiRow).toBeDefined();
    const deleteMemberBtn = Array.from(budiRow!.querySelectorAll('button')).find((b) =>
      b.textContent?.trim() === 'Hapus'
    ) as HTMLButtonElement | undefined;
    expect(deleteMemberBtn).toBeDefined();
    deleteMemberBtn!.click();
    await waitTick(40);

    const hapusAngCall = invokedCalls.find((c) => {
      const b = c.args?.body as Record<string, unknown> | undefined;
      return c.cmd === 'finkas_api_post' && b?.action === 'hapusAnggota';
    });
    expect(hapusAngCall).toBeDefined();
    expect((hapusAngCall!.args!.body as Record<string, unknown>).id).toBe('ANG-1');
    expect((hapusAngCall!.args!.body as Record<string, unknown>).idAnggota).toBe('ANG-1');

    // Switch to Kategori tab & delete KAT-K1 -> must include id: 'KAT-K1'
    const katTab = Array.from(target.querySelectorAll('[role="tab"]')).find((b) =>
      b.textContent?.includes('Kategori')
    ) as HTMLButtonElement | undefined;
    expect(katTab).toBeDefined();
    katTab!.click();
    await waitTick(30);

    const katItem = Array.from(target.querySelectorAll('.desk-list-item')).find((el) =>
      el.textContent?.includes('KAT-K1')
    );
    expect(katItem).toBeDefined();
    const deleteKatBtn = Array.from(katItem!.querySelectorAll('button')).find((b) =>
      b.textContent?.trim() === 'Hapus'
    ) as HTMLButtonElement | undefined;
    expect(deleteKatBtn).toBeDefined();
    deleteKatBtn!.click();
    await waitTick(40);

    const hapusKatCall = invokedCalls.find((c) => {
      const b = c.args?.body as Record<string, unknown> | undefined;
      return c.cmd === 'finkas_api_post' && b?.action === 'hapusKategori';
    });
    expect(hapusKatCall).toBeDefined();
    expect((hapusKatCall!.args!.body as Record<string, unknown>).id).toBe('KAT-K1');
    expect((hapusKatCall!.args!.body as Record<string, unknown>).idKategori).toBe('KAT-K1');

    // Switch to Grup & Super Admin tab -> parses nested { data: { groups: [...] } }
    const grpTab = Array.from(target.querySelectorAll('[role="tab"]')).find((b) =>
      b.textContent?.includes('Grup & Super Admin')
    ) as HTMLButtonElement | undefined;
    expect(grpTab).toBeDefined();
    grpTab!.click();
    await waitTick(50);

    expect(target.textContent).toContain('Kas Gamma');
    expect(target.textContent).toContain('root@finkas.test');
  });

  it('OfflineQueueView enforces per-group isolation and hides delete for non-admin viewers', async () => {
    localStorage.setItem('finkas_active_group', 'kas-a');
    localStorage.setItem('finkas_active_group_name', 'Kas Alpha');
    installTauriMock({
      groupSessions: { 'kas-a': 'tok-group-a' },
      offlineItems: [
        {
          id: 1,
          queuedAt: '2026-01-15T03:00:00.000Z',
          payload: {
            action: 'tambahTransaksi',
            groupId: 'kas-a',
            operationId: 'OP-ALPHA-1',
            dataForm: { nominal: 10000, keterangan: 'Iuran Alpha' },
          },
        },
        {
          id: 2,
          queuedAt: '2026-01-15T03:05:00.000Z',
          payload: {
            action: 'tambahTransaksi',
            groupId: 'kas-b',
            operationId: 'OP-SECRET-BETA',
            dataForm: { nominal: 999000, keterangan: 'Rahasia Grup Beta' },
          },
        },
      ],
    });

    const [{ flushSync, mount, unmount }, { default: DesktopApp }, { desktopStore }] = await Promise.all([
      import('svelte'),
      import('../../native/ui/DesktopApp.svelte'),
      import('../../native/ui/lib/desktop-store.svelte'),
    ]);
    svelteUnmount = unmount;
    svelteFlushSync = flushSync;

    mounted = mount(DesktopApp, { target });
    await waitTick(60);

    desktopStore.setView('offline-queue');
    await waitTick(50);

    // No "Semua Grup" tab
    expect(target.textContent).not.toContain('Semua Grup');
    // Shows only active group payload
    expect(target.textContent).toContain('Iuran Alpha');
    expect(target.textContent).not.toContain('Rahasia Grup Beta');
    expect(target.textContent).not.toContain('OP-SECRET-BETA');
    // Shows anonymous count pill for other group
    expect(target.textContent).toContain('1 antrean di grup lain');
    // Non-admin viewer cannot see Hapus button/column
    const deleteBtns = Array.from(target.querySelectorAll('.ledger-table button')).filter((b) =>
      b.textContent?.trim() === 'Hapus'
    );
    expect(deleteBtns.length).toBe(0);
    expect(target.querySelector('.ledger-table thead')?.textContent).not.toContain('Kelola');
  });

  it('DesktopInspector Bulk Iuran preserves checked members across search and handles result.data.rows; desktopStore prevents group-switch race and forces reload on admin login', async () => {
    localStorage.setItem('finkas_active_group', 'kas-a');
    localStorage.setItem('finkas_active_group_name', 'Kas Alpha');

    let readCountA = 0;
    let resolveSlowReadA: ((val: unknown) => void) | null = null;
    let holdFirstGroupARead = false;

    installTauriMock({
      adminSession: 'tok-admin-1',
      groupSessions: { 'kas-a': 'tok-group-a', 'kas-b': 'tok-group-b' },
      onApiPost(endpoint, body) {
        if (endpoint === '/api/data' && body.action === 'tambahTransaksiMassal') {
          const df = (body.dataForm || {}) as Record<string, unknown>;
          const ids = (df.arrIdAnggota || []) as string[];
          return {
            reachable: true,
            response: {
              status: true,
              httpStatus: 200,
              data: {
                rows: ids.map((id, i) => ({
                  ID_Transaksi: `TRX-BULK-${i + 1}`,
                  Timestamp: new Date().toISOString(),
                  Tipe_Arus: 'Masuk',
                  ID_Kategori: String(df.idKategori || 'KAT-M1'),
                  ID_Anggota: id,
                  Bulan_Iuran: String(df.bulanIuran || 'Februari'),
                  Tahun_Iuran: String(df.tahunIuran || '2026'),
                  Nominal: Number(df.nominal || 10000),
                  Keterangan: String(df.keterangan || 'Iuran Anggota'),
                  groupId: 'kas-a',
                })),
              },
            },
          };
        }
        if (endpoint === '/api/data' && body.action === 'read') {
          const gid = String(body.groupId || 'kas-a');
          if (gid === 'kas-a') {
            readCountA += 1;
            if (holdFirstGroupARead) {
              holdFirstGroupARead = false;
              return new Promise((resolve) => {
                resolveSlowReadA = resolve;
              });
            }
          }
          if (gid === 'kas-b') {
            return {
              reachable: true,
              response: {
                status: true,
                httpStatus: 200,
                groupId: 'kas-b',
                data: {
                  anggota: [],
                  kategori: SAMPLE_KATEGORI,
                  transaksi: [
                    {
                      ID_Transaksi: 'TRX-B-1',
                      Timestamp: '2026-01-11T05:00:00.000Z',
                      Tipe_Arus: 'Masuk',
                      ID_Kategori: 'KAT-M1',
                      ID_Anggota: '-',
                      Bulan_Iuran: '-',
                      Tahun_Iuran: '-',
                      Nominal: 25000,
                      Keterangan: 'Saldo Awal Beta',
                      groupId: 'kas-b',
                    },
                  ],
                  settings: { skippedMonths: [], kasStart: '11-2025', paymentAccount: null },
                  updatedAt: '2026-01-16T03:00:00.000Z',
                },
              },
            };
          }
        }
        if (endpoint === '/api/login') {
          return {
            reachable: true,
            response: {
              status: true,
              httpStatus: 200,
              data: {
                sessionToken: 'tok-admin-elevated',
                role: 'admin',
                email: 'admin@finkas.test',
                groupId: 'kas-a',
              },
            },
          };
        }
        return undefined;
      },
    });

    const [
      { flushSync, mount, unmount },
      { default: DesktopApp },
      { desktopStore },
      { appStore },
    ] = await Promise.all([
      import('svelte'),
      import('../../native/ui/DesktopApp.svelte'),
      import('../../native/ui/lib/desktop-store.svelte'),
      import('../../src/svelte/stores/app.svelte'),
    ]);
    svelteUnmount = unmount;
    svelteFlushSync = flushSync;

    mounted = mount(DesktopApp, { target });
    await waitTick(60);

    // 1) Bulk Iuran preserves checked members across search filter & reads result.data.rows
    desktopStore.setYear(2026);
    desktopStore.openComposer('iuran');
    await waitTick(30);

    const monthSelect = target.querySelector('#comp-bulan') as HTMLSelectElement | null;
    expect(monthSelect).not.toBeNull();
    monthSelect!.value = 'Februari';
    monthSelect!.dispatchEvent(new Event('change', { bubbles: true }));
    await waitTick(20);

    const searchInput = target.querySelector('#comp-bulk-search') as HTMLInputElement | null;
    expect(searchInput).not.toBeNull();

    // Check Budi
    const budiCheckbox = Array.from(target.querySelectorAll('.bulk-check-item')).find((el) =>
      el.textContent?.includes('Budi Santoso')
    )?.querySelector('input[type="checkbox"]') as HTMLInputElement | undefined;
    expect(budiCheckbox).toBeDefined();
    budiCheckbox!.checked = true;
    budiCheckbox!.dispatchEvent(new Event('change', { bubbles: true }));
    await waitTick(20);

    // Filter to Siti -> Budi hidden, still counted!
    searchInput!.value = 'Siti';
    searchInput!.dispatchEvent(new Event('input', { bubbles: true }));
    await waitTick(20);

    const sitiCheckbox = Array.from(target.querySelectorAll('.bulk-check-item')).find((el) =>
      el.textContent?.includes('Siti Aminah')
    )?.querySelector('input[type="checkbox"]') as HTMLInputElement | undefined;
    expect(sitiCheckbox).toBeDefined();
    sitiCheckbox!.checked = true;
    sitiCheckbox!.dispatchEvent(new Event('change', { bubbles: true }));
    await waitTick(20);

    expect(target.textContent).toContain('2 dipilih');

    // Submit bulk form -> reads result.data.rows
    const bulkForm = target.querySelector('.desk-inspector form.insp-section') as HTMLFormElement | null;
    expect(bulkForm).not.toBeNull();
    bulkForm!.dispatchEvent(new SubmitEvent('submit', { bubbles: true, cancelable: true }));
    await waitTick(50);

    expect(appStore.transaksi.some((t) => t.ID_Transaksi === 'TRX-BULK-1')).toBe(true);
    expect(appStore.transaksi.some((t) => t.ID_Transaksi === 'TRX-BULK-2')).toBe(true);

    // 2) Group-switch mid-flight does not drop the newly selected group's load
    holdFirstGroupARead = true;
    const staleLoad = desktopStore.loadActiveGroupData(true, false);
    await waitTick(10);
    await desktopStore.selectGroup('kas-b');
    await waitTick(30);
    expect(appStore.activeGroupId).toBe('kas-b');
    expect(appStore.transaksi.some((t) => t.ID_Transaksi === 'TRX-B-1')).toBe(true);

    // Resolve stale group A read -> must NOT overwrite group B state
    resolveSlowReadA?.({
      reachable: true,
      response: {
        status: true,
        httpStatus: 200,
        groupId: 'kas-a',
        data: {
          anggota: SAMPLE_ANGGOTA,
          kategori: SAMPLE_KATEGORI,
          transaksi: [{ ...SAMPLE_TRANSAKSI[0], ID_Transaksi: 'TRX-STALE-A' }],
          settings: { skippedMonths: [], kasStart: '11-2025', paymentAccount: null },
          updatedAt: '2026-01-10T03:00:00.000Z',
        },
      },
    });
    const staleOk = await staleLoad;
    expect(staleOk).toBe(false);
    expect(appStore.transaksi.some((t) => t.ID_Transaksi === 'TRX-STALE-A')).toBe(false);
    expect(appStore.transaksi.some((t) => t.ID_Transaksi === 'TRX-B-1')).toBe(true);

    // 3) Admin login on an already-loaded group forces a reload
    await desktopStore.selectGroup('kas-a');
    await waitTick(30);
    const beforeLoginReads = readCountA;
    const loginRes = await desktopStore.submitAdminLogin('admin@finkas.test', 'secret123');
    expect(loginRes.ok).toBe(true);
    await waitTick(30);
    expect(readCountA).toBeGreaterThan(beforeLoginReads);
  });

  it('contains zero .innerHTML usages anywhere in native/ui/', () => {
    const uiDir = resolve(process.cwd(), 'native/ui');
    const files = collectSourceFiles(uiDir);
    expect(files.length).toBeGreaterThan(0);

    const offenders: string[] = [];
    for (const file of files) {
      const content = readFileSync(file, 'utf8');
      if (/\.innerHTML\b/.test(content)) {
        offenders.push(file);
      }
    }
    expect(offenders).toEqual([]);
  });
});
