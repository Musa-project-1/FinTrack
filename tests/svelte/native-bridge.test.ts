import { afterEach, expect, it, vi } from 'vitest';
import { apiPost } from 'finkas/core/api-client';
import { addOfflineItem, deleteOfflineItem, getOfflineItems } from 'finkas/core/offline-store';
import {
  confirmAction, getPublicOrigin, isNativeApp, nativeOfflineList, nativeOpenExternal,
  nativeRuntimeInfo, primeNativeRuntime, writeClipboardText
} from 'finkas/core/native-bridge';
import {
  clearAdminSession, getAdminEmail, getAdminRole, getAdminSession, getAdminViewMode,
  getGroupSession, hydrateNativeSessions, setActiveGroupId, setAdminRole, setAdminSession,
  setGroupSession, setState, subscribeState
} from 'finkas/core/state';
import {
  cetakLaporanTahunan, cetakStruk, copyGroupWhatsAppAction, copyMonthlyRecap, countQueuedTransactionsByGroup,
  exportJSONBackup, exportMonthlyCashCSV, exportToCSV, loginGoogleSuperAdminAction,
  printMonthlyCashReport, showCredentialsModal, triggerBlobDownload
} from '../../src/svelte/mount';

const native = () => {
  const invoke = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal('__TAURI_INTERNALS__', { invoke });
  return invoke;
};

const row = {
  ID_Transaksi: 'T-1', Tipe_Arus: 'Masuk' as const, Timestamp: '2026-12-05T00:00:00Z',
  ID_Kategori: 'kas', ID_Anggota: '-', Bulan_Iuran: '-', Tahun_Iuran: '-',
  Nominal: 5000, Keterangan: 'Kas ☕'
};

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
  clearAdminSession();
  setActiveGroupId('');
  setState({ transaksi: [], anggota: [] });
  localStorage.clear();
  document.body.replaceChildren();
});

it('uses browser fetch, clipboard, confirmation, origin and local sessions without a callable invoke', async () => {
  expect(isNativeApp()).toBe(false);
  await primeNativeRuntime();
  await hydrateNativeSessions();
  const fetch = vi.fn().mockResolvedValue(Response.json({ status: true }, { status: 201 }));
  vi.stubGlobal('fetch', fetch);
  expect(await apiPost('/api/data', { action: 'read' })).toEqual({ status: true, httpStatus: 201 });
  expect(fetch).toHaveBeenCalledWith('/api/data', expect.objectContaining({ credentials: 'omit', body: '{"action":"read"}' }));
  const writeText = vi.fn();
  vi.stubGlobal('navigator', { clipboard: { writeText } });
  vi.spyOn(window, 'confirm').mockReturnValue(true);
  await writeClipboardText('salin');
  expect(writeText).toHaveBeenCalledWith('salin');
  expect(await confirmAction('Lanjut?')).toBe(true);
  expect(window.confirm).toHaveBeenCalledWith('Lanjut?');
  expect(getPublicOrigin()).toBe(window.location.origin);
  vi.stubGlobal('__TAURI_INTERNALS__', {});
  expect(isNativeApp()).toBe(false);
  setAdminSession('web');
  setGroupSession('GRP', 'member');
  expect(localStorage.getItem('finkas_admin_session')).toBe('web');
  expect(localStorage.getItem('finkas_group_sessions')).toBe('{"GRP":"member"}');
  await expect(getOfflineItems()).rejects.toThrow('IndexedDB');
});

it('keeps HTTP errors reachable and maps transport and IPC errors to offline', async () => {
  const invoke = native();
  const response = { httpStatus: 403, status: false, message: 'Forbidden' };
  invoke.mockResolvedValueOnce({ reachable: true, response })
    .mockResolvedValueOnce({ reachable: false }).mockRejectedValueOnce(new Error('offline'));
  const fetch = vi.fn();
  vi.stubGlobal('fetch', fetch);
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  expect(await apiPost('/api/data', { id: 1 })).toEqual(response);
  expect(invoke).toHaveBeenCalledWith('finkas_api_post', { endpoint: '/api/data', body: { id: 1 } });
  expect(await apiPost('/api/data', {})).toBeNull();
  expect(await apiPost('/api/data', {})).toBeNull();
  expect(fetch).not.toHaveBeenCalled();
});

it('forwards queue envelopes and optional group filters without IndexedDB', async () => {
  vi.stubGlobal('indexedDB', undefined);
  const item = { queuedAt: '2026-12-01', payload: { action: 'tambahAnggota', groupId: 'GRP' } };
  const invoke = native().mockResolvedValueOnce(7).mockResolvedValueOnce([{ id: 7, ...item }]);
  expect(await addOfflineItem(item)).toBe(7);
  expect(await getOfflineItems()).toEqual([{ id: 7, ...item }]);
  await nativeOfflineList('GRP');
  await deleteOfflineItem(7);
  expect(invoke.mock.calls).toEqual([
    ['finkas_offline_add', { item }], ['finkas_offline_list', { groupId: null }],
    ['finkas_offline_list', { groupId: 'GRP' }], ['finkas_offline_delete', { id: 7 }]
  ]);
  invoke.mockResolvedValueOnce([{ id: 8, ...item }]);
  expect(await countQueuedTransactionsByGroup()).toEqual({ GRP: 1 });
});

it('migrates five session fields, prefers the vault and serializes logout after writes', async () => {
  const entries = {
    admin_session: 'legacy', group_sessions: '{"GRP":"member"}', admin_email: 'admin@example.org',
    admin_role: 'superadmin', admin_view_mode: 'anggota'
  };
  for (const [key, value] of Object.entries(entries)) localStorage.setItem('finkas_' + key, value);
  const vault = new Map([['admin_session', 'current']]);
  const invoke = native().mockImplementation(async (command, { key, value }) => {
    if (command === 'finkas_vault_get') return vault.get(key) ?? null;
    if (command === 'finkas_vault_set') vault.set(key, value);
    if (command === 'finkas_vault_delete') vault.delete(key);
  });
  const listener = vi.fn();
  const unsubscribe = subscribeState(listener);
  await hydrateNativeSessions();
  unsubscribe();
  expect(listener).toHaveBeenCalledWith('session');
  expect(Object.fromEntries(vault)).toEqual({ ...entries, admin_session: 'current' });
  expect(getAdminSession()).toBe('current');
  expect(getAdminEmail()).toBe(entries.admin_email);
  expect(getAdminRole()).toBe(entries.admin_role);
  expect(getAdminViewMode()).toBe('anggota');
  expect(getGroupSession('GRP')).toBe('member');
  expect(localStorage.length).toBe(0);
  setAdminSession('next');
  await setGroupSession('GRP', 'new');
  expect(vault.get('admin_session')).toBe('next');
  expect(vault.get('group_sessions')).toBe('{"GRP":"new"}');
  setAdminSession('last');
  clearAdminSession();
  await hydrateNativeSessions();
  expect(invoke).toHaveBeenCalledWith('finkas_vault_delete', { key: 'admin_session' });
  expect(vault.size).toBe(0);
  expect(getAdminSession()).toBe('');
  expect(getGroupSession('GRP')).toBe('');
  expect(localStorage.length).toBe(0);
});

it('gives native login guidance without injecting Google scripts', async () => {
  native();
  const container = document.createElement('div');
  container.id = 'toast-container';
  document.body.append(container);
  await loginGoogleSuperAdminAction();
  expect(container.querySelector('.info')?.textContent).toContain(
    'Login Google Super Admin belum tersedia di aplikasi native v1.0. Gunakan kata sandi master.'
  );
  expect(document.querySelector('script[src*="accounts.google.com"]')).toBeNull();
});

it('copies the public origin, omits declined passwords and caches the runtime origin', async () => {
  setAdminSession('admin');
  setAdminRole('superadmin');
  const invoke = native().mockResolvedValueOnce(false);
  expect(getPublicOrigin()).toBe('https://finkas.vercel.app');
  showCredentialsModal({ nama: 'Kas', pin: '', email: '', pwd: 'excluded' });
  await copyGroupWhatsAppAction();
  expect(invoke).toHaveBeenCalledWith('finkas_confirm', { title: 'Finkas', message: expect.stringContaining('kata sandi') });
  const text = invoke.mock.calls[1][1].text;
  expect(invoke.mock.calls[1][0]).toBe('finkas_clipboard_write');
  expect(text).toContain('https://finkas.vercel.app');
  expect(text).not.toMatch(/tauri\.localhost|excluded/);
  invoke.mockResolvedValueOnce({ publicOrigin: 'https://example.org' });
  await Promise.all([primeNativeRuntime(), nativeRuntimeInfo()]);
  expect(getPublicOrigin()).toBe('https://example.org');
  expect(invoke.mock.calls.filter(([name]) => name === 'finkas_runtime_info')).toHaveLength(1);
  await nativeOpenExternal('https://wa.me/123');
  expect(invoke).toHaveBeenCalledWith('finkas_open_external', { url: 'https://wa.me/123' });
});

it('opens all three print previews, saves UTF-8 CSVs and copies recap through IPC', async () => {
  const invoke = native().mockResolvedValue({ opened: true, saved: true });
  const open = vi.spyOn(window, 'open');
  setState({ transaksi: [row], anggota: [{ ID_Anggota: 'A', Nama_Anggota: 'Budi', Status_Aktif: 'Aktif' }] });
  const printed = printMonthlyCashReport('2026-12');
  expect(printed).toMatchObject({ printed: true, blocked: false });
  cetakStruk('T-1');
  cetakLaporanTahunan();
  const previews = invoke.mock.calls.filter(([name]) => name === 'finkas_print_html');
  expect(previews).toHaveLength(3);
  expect(previews[0][1].html).toBe(printed.html);
  expect(previews[1][1].html).toContain('Kas ☕');
  expect(previews[2][1].html).toContain('Budi');
  expect(open).not.toHaveBeenCalled();
  const { csv } = exportMonthlyCashCSV('2026-12');
  await exportToCSV();
  await vi.waitFor(() => expect(invoke.mock.calls.filter(([name]) => name === 'finkas_save_file')).toHaveLength(2));
  expect(invoke).toHaveBeenCalledWith('finkas_save_file', {
    filename: 'Laporan_Kas_2026-12.csv', mimeType: 'text/csv;charset=utf-8',
    contentBase64: Buffer.from(csv).toString('base64')
  });
  await copyMonthlyRecap();
  expect(invoke).toHaveBeenCalledWith('finkas_clipboard_write', { text: expect.stringContaining('Rekap Kas') });
});

it('blocks invalid monthly reports before any native print or save', () => {
  const invoke = native();
  setState({ transaksi: [{ ...row, Timestamp: 'invalid' }] });
  expect(printMonthlyCashReport('2026-12', { allowIncomplete: true })).toMatchObject({ blocked: true, printed: false });
  expect(exportMonthlyCashCSV('2026-12', { allowIncomplete: true })).toMatchObject({ blocked: true, exported: false });
  expect(invoke).not.toHaveBeenCalled();
});

it('saves attachment bytes with a sanitized filename and canonical MIME type', async () => {
  const invoke = native().mockResolvedValue({ saved: true });
  await triggerBlobDownload(new Blob([new Uint8Array([0, 255])], { type: 'image/jpg' }), '../bukti.jpg');
  expect(invoke).toHaveBeenCalledWith('finkas_save_file', {
    filename: 'bukti.jpg', contentBase64: 'AP8=', mimeType: 'image/jpeg'
  });
});

it('does not log a successful backup when the save dialog is cancelled', async () => {
  setActiveGroupId('GRP');
  setAdminSession('admin');
  const snapshot = { data: { transaksi: [] } };
  const invoke = native().mockResolvedValueOnce([]).mockResolvedValueOnce({
    reachable: true, response: { status: true, httpStatus: 200, data: { snapshot } }
  }).mockResolvedValueOnce({ saved: false, path: null });
  await exportJSONBackup();
  expect(invoke).toHaveBeenCalledWith('finkas_save_file', {
    filename: expect.stringMatching(/^Finkas_Backup_GRP_.*\.json$/),
    contentBase64: Buffer.from(JSON.stringify(snapshot, null, 2)).toString('base64'),
    mimeType: 'application/json;charset=utf-8'
  });
  expect(invoke.mock.calls.filter(([name]) => name === 'finkas_api_post')).toHaveLength(1);
});
