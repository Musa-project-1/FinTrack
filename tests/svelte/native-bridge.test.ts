import { afterEach, expect, it, vi } from 'vitest';
import { flushSync, mount, unmount } from 'svelte';
import * as bridge from 'finkas/core/native-bridge';
import { ONBOARDING_SEEN_KEY } from 'finkas/core/config';
import { checkForUpdate, notifySynced } from 'finkas/core/sync';
import { initGroupsUI, syncNativeWindowTitle } from '../../src/svelte/handlers/groups';
import { getAutoPrivacyOnBlur, handleNativeFocus, setAutoPrivacyOnBlur, setPrivacyMode } from '../../src/svelte/handlers/navigation';
import { runAutoBackupIfDue, runManualAutoBackupNow } from '../../src/svelte/handlers/backup';
import { openModal, closeModal } from '../../src/svelte/ui/modal';
import AuthModals from '../../src/svelte/shell/modals/AuthModals.svelte';
import TampilanModal from '../../src/svelte/shell/modals/TampilanModal.svelte';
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
  document.body.classList.remove('privacy-mode', 'modal-open');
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

function toastContainer() {
  const container = document.createElement('div');
  container.id = 'toast-container';
  document.body.append(container);
  return container;
}

it('registers persistent event callbacks, unwraps payloads and releases both listener IDs', async () => {
  const invoke = native();
  const handler = vi.fn();
  const noop = await bridge.onNativeEvent('test', handler);
  noop();
  expect(invoke).not.toHaveBeenCalled();
  const transformCallback = vi.fn().mockReturnValue(42);
  const unregisterCallback = vi.fn();
  const unregisterListener = vi.fn();
  vi.stubGlobal('__TAURI_INTERNALS__', { invoke, transformCallback, unregisterCallback });
  vi.stubGlobal('__TAURI_EVENT_PLUGIN_INTERNALS__', { unregisterListener });
  invoke.mockResolvedValueOnce(7);
  const event = 'finkas-window-focus';
  const stop = await bridge.onNativeEvent(event, handler);
  expect(invoke).toHaveBeenCalledWith('plugin:event|listen', { event, handler: 42, target: { kind: 'Any' } });
  transformCallback.mock.calls[0][0]({ payload: false });
  expect(handler).toHaveBeenCalledWith(false);
  stop();
  expect(unregisterListener).toHaveBeenCalledWith(event, 7);
  expect(unregisterCallback).toHaveBeenCalledWith(42);
  expect(invoke).toHaveBeenCalledWith('plugin:event|unlisten', { event, eventId: 7 });
});

it('keeps first-run web onboarding and web settings unchanged', async () => {
  const auth = mount(AuthModals, { target: document.body });
  const settings = mount(TampilanModal, { target: document.body });
  flushSync();
  expect(document.querySelector('#modal-about')?.textContent).toContain('Progressive Web App');
  expect(document.querySelector('.native-settings-section')).toBeNull();
  expect(document.body.textContent).not.toContain('Periksa Pembaruan');
  await unmount(auth);
  await unmount(settings);
  const replace = vi.fn();
  vi.stubGlobal('window', { location: { replace }, addEventListener: vi.fn() });
  initGroupsUI();
  expect(replace).toHaveBeenCalledWith('onboarding.html');
  expect(localStorage.getItem(ONBOARDING_SEEN_KEY)).toBeNull();
});

it('sets the native title and reveals only the saved file from its toast', async () => {
  const invoke = native();
  syncNativeWindowTitle('Kas ☕');
  expect(invoke).toHaveBeenCalledWith('finkas_set_window_title', { title: 'Finkas — Kas ☕' });
  const container = toastContainer();
  const path = '/kas/bukti.jpg';
  invoke.mockResolvedValueOnce({ saved: true, path });
  await triggerBlobDownload(new Blob(['test'], { type: 'image/jpeg' }), 'bukti.jpg');
  const action = container.querySelector<HTMLButtonElement>('.toast-action-btn');
  expect(action?.textContent).toBe('Buka Folder');
  action?.click();
  expect(invoke).toHaveBeenCalledWith('finkas_reveal_file', { path });
});

it('masks on duplicate blur events without changing the saved manual preference', () => {
  native();
  expect(getAutoPrivacyOnBlur()).toBe(false);
  setAutoPrivacyOnBlur(true);
  expect(localStorage.getItem('finkas_native_auto_privacy_blur')).toBe('1');
  for (const mode of ['off', 'on']) {
    setPrivacyMode(mode);
    handleNativeFocus(false);
    handleNativeFocus(false);
    expect(document.body.classList.contains('privacy-mode')).toBe(true);
    expect(localStorage.getItem('finkas_privacy_mode')).toBe(mode);
    handleNativeFocus(true);
    expect(document.body.classList.contains('privacy-mode')).toBe(mode === 'on');
  }
});

it('notifies once for the same remote update even after a stale refresh', async () => {
  setActiveGroupId('SYNC');
  setAdminSession('admin');
  const invoke = native().mockResolvedValue({
    reachable: true, response: { status: true, httpStatus: 200, data: { hasUpdate: true, updatedAt: '2026-12-02' } }
  });
  notifySynced('2026-12-01');
  await checkForUpdate();
  await checkForUpdate();
  notifySynced('2026-12-01');
  await checkForUpdate();
  expect(invoke.mock.calls.filter(([cmd]) => cmd === 'finkas_notify')).toEqual([['finkas_notify', {
    title: 'Finkas — Data Kas Diperbarui', body: 'Ada catatan kas baru dari pengurus lain. Buka Finkas untuk memuat ulang.'
  }]]);
});

const backupConfig = {
  enabled: true, folder: '/kas', intervalHours: 24, maxFiles: 10, lastBackupAtByGroup: {} as Record<string, string>
};

it('runs due and manual snapshots, skipping recent backups and pending writes', async () => {
  setActiveGroupId('GRP');
  setAdminSession('admin');
  const container = toastContainer();
  const snapshot = { group: { id: 'GRP' }, data: { transaksi: [row] } };
  const config = { ...backupConfig, lastBackupAtByGroup: { GRP: new Date().toISOString() } };
  let pending = true;
  const invoke = native().mockImplementation(async command => {
    if (command === 'finkas_auto_backup_get_config') return config;
    if (command === 'finkas_offline_list') return pending ? [{ id: 1 }] : [];
    if (command === 'finkas_api_post') return { reachable: true, response: { status: true, httpStatus: 200, data: { snapshot } } };
    if (command === 'finkas_auto_backup_run') return { savedPath: '/kas/backup.json' };
  });
  await runAutoBackupIfDue();
  expect(invoke).toHaveBeenCalledTimes(1);
  expect(invoke).toHaveBeenCalledWith('finkas_auto_backup_get_config', undefined);
  config.lastBackupAtByGroup.GRP = '2000-01-01';
  await runAutoBackupIfDue();
  expect(invoke).toHaveBeenCalledWith('finkas_offline_list', { groupId: 'GRP' });
  expect(invoke.mock.calls.some(([cmd]) => cmd === 'finkas_api_post')).toBe(false);
  pending = false;
  await runAutoBackupIfDue();
  expect(invoke).toHaveBeenCalledWith('finkas_auto_backup_run', { groupId: 'GRP', snapshotJson: JSON.stringify(snapshot, null, 2) });
  expect(container.childElementCount).toBe(0);
  config.lastBackupAtByGroup.GRP = new Date().toISOString();
  await runManualAutoBackupNow();
  expect(invoke.mock.calls.filter(([cmd]) => cmd === 'finkas_auto_backup_run')).toHaveLength(2);
  expect(container.querySelector('.toast-action-btn')?.textContent).toBe('Buka Folder');
});

it('renders desktop metadata and settings, and handles current, downloadable and signed updates', async () => {
  setAdminSession('admin');
  const invoke = native().mockResolvedValueOnce(backupConfig);
  vi.spyOn(bridge, 'nativeRuntimeInfo').mockResolvedValue({
    platform: 'windows', version: '1.1.0', isDesktop: true, vaultMode: 'os-keyring',
    updaterSigned: false, apiBaseUrl: '', publicOrigin: ''
  });
  const container = toastContainer();
  const auth = mount(AuthModals, { target: document.body });
  const settings = mount(TampilanModal, { target: document.body });
  try {
    flushSync();
    await vi.waitFor(() => expect(document.querySelector('#native-auto-backup-enabled')).toBeTruthy());
    invoke.mockResolvedValueOnce({ ...backupConfig, enabled: false });
    document.querySelector<HTMLInputElement>('#native-auto-backup-enabled')!.click();
    expect(invoke).toHaveBeenCalledWith('finkas_auto_backup_set_config', {
      enabled: false, folder: '/kas', intervalHours: 24, maxFiles: 10
    });
    const about = document.querySelector('#modal-about')!;
    openModal('modal-about');
    expect(about.textContent).toContain('Finkas Desktop (Windows)');
    expect(about.textContent).toContain('OS Keyring · SQLite WAL');
    expect(about.textContent).toContain('v1.1.0');
    const check = about.querySelector<HTMLButtonElement>('button.btn-secondary')!;
    invoke.mockResolvedValueOnce({ available: false, currentVersion: '1.1.0' });
    check.click();
    await vi.waitFor(() => expect(container.textContent).toContain('Finkas sudah menggunakan versi terbaru (v1.1.0).'));
    expect(invoke).toHaveBeenCalledWith('finkas_check_update', undefined);
    const releaseUrl = 'https://github.com/Musa-project-1/FinTrack/releases/latest';
    invoke.mockResolvedValueOnce({ available: true, canInstallInApp: false, latestVersion: 'v1.2.0-native', releaseUrl });
    check.click();
    await vi.waitFor(() => expect(container.textContent).toContain('Unduh Rilis'));
    expect(about.contains(container)).toBe(true);
    container.querySelector<HTMLButtonElement>('.toast-action-btn')!.click();
    expect(invoke).toHaveBeenCalledWith('finkas_open_external', { url: releaseUrl });
    invoke.mockResolvedValueOnce({ available: true, canInstallInApp: true, latestVersion: '1.2.0' })
      .mockResolvedValueOnce(true).mockResolvedValueOnce(true);
    check.click();
    await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith('finkas_install_update', undefined));
  } finally {
    closeModal('modal-about', true);
    expect(container.parentElement).toBe(document.body);
    await unmount(auth);
    await unmount(settings);
  }
});

it('opens the native group picker on first launch', async () => {
  const invoke = native().mockImplementation(async cmd => cmd === 'finkas_offline_list' ? [] :
    { reachable: true, response: { status: true, data: [] } });
  const picker = document.createElement('dialog');
  picker.id = 'modal-groups';
  document.body.append(picker);
  initGroupsUI();
  expect(localStorage.getItem(ONBOARDING_SEEN_KEY)).toBe('1');
  expect(picker.open).toBe(true);
  expect(invoke).toHaveBeenCalledWith('finkas_set_window_title', { title: 'Finkas' });
  picker.close();
  await new Promise(resolve => setTimeout(resolve, 0));
});
