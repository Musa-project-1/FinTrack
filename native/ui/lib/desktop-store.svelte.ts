/**
 * Unified Svelte 5 runes controller for the Finkas Native Desktop Workspace.
 * Coordinates navigation, docked inspector, group switching, live sync,
 * theme/palette/privacy state, offline queue count, and Tauri desktop events.
 */
import {
  API,
  ACTIVE_GROUP_NAME_KEY,
  GROUP_OPEN_KEY,
  THEME_KEY,
} from 'finkas/core/config';
import {
  fetchGroupsApi,
  fetchInitialData,
  loginAdminApi,
  logoutAdminApi,
} from 'finkas/core/api';
import { apiPost } from 'finkas/core/api-client';
import { billingPeriod } from 'finkas/core/dues';
import {
  confirmAction,
  getCachedRuntimeInfo,
  isNativeApp,
  nativeAutoBackupGetConfig,
  nativeCheckUpdate,
  nativeInstallUpdate,
  nativeNotify,
  nativeOpenExternal,
  nativeSetWindowTitle,
  onNativeEvent,
  primeNativeRuntime,
  type RuntimeInfo,
} from 'finkas/core/native-bridge';
import { countQueuedTransactions, syncOfflineTransactions } from 'finkas/core/offline';
import {
  clearAdminSession,
  clearCache,
  clearGroupSession,
  getActiveGroupId,
  getAdminSession,
  getGroupName,
  getGroups,
  getGroupSession,
  getIsAdminSession,
  getIsSuperAdmin,
  hydrateNativeSessions,
  loadCache,
  resetLedgerState,
  resolveSessionToken,
  saveCache,
  setActiveGroupId,
  setAdminViewMode,
  setCurrentRekapYear,
  setGroups,
  setGroupSession,
  setState,
} from 'finkas/core/state';
import { initSync, notifySynced } from 'finkas/core/sync';
import { isOnline, showToast } from 'finkas/core/utils';
import { runAutoBackupIfDue } from '../../../src/svelte/handlers/backup';
import { appStore } from '../../../src/svelte/stores/app.svelte';

export type DesktopView =
  | 'iuran'
  | 'history'
  | 'stats'
  | 'cash-report'
  | 'master'
  | 'offline-queue'
  | 'audit'
  | 'settings';

export type InspectorState =
  | { kind: 'none' }
  | { kind: 'receipt'; trxId: string }
  | { kind: 'member'; memberId: string; quickPayMonthIdx?: number; quickPayYear?: number }
  | { kind: 'composer'; tab: 'iuran' | 'operasional' }
  | { kind: 'edit-trx'; trxId: string };

export type AuthModalState =
  | { kind: 'none' }
  | { kind: 'admin-login' }
  | { kind: 'group-pin'; groupId: string; groupName: string };

export type PaletteKey = 'cobalt' | 'terracotta' | 'charcoal' | 'indigo';
export type ThemeMode = 'light' | 'dark' | 'auto';

const SIDEBAR_KEY = 'finkas_native_sidebar_collapsed';
const PALETTE_KEY = 'finkas_palette';
const PRIVACY_KEY = 'finkas_privacy_mode';
const AUTO_PRIVACY_BLUR_KEY = 'finkas_native_auto_privacy_blur';
const VALID_PALETTES: readonly PaletteKey[] = ['cobalt', 'terracotta', 'charcoal', 'indigo'];

const readStorage = (key: string, fallback = ''): string => {
  try {
    return localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
};

const writeStorage = (key: string, value: string): void => {
  try {
    localStorage.setItem(key, value);
  } catch {}
};

class DesktopStore {
  activeView = $state<DesktopView>('iuran');
  sidebarCollapsed = $state<boolean>(readStorage(SIDEBAR_KEY) === '1');
  commandPaletteOpen = $state<boolean>(false);
  inspector = $state<InspectorState>({ kind: 'none' });
  authModal = $state<AuthModalState>({ kind: 'none' });

  themeMode = $state<ThemeMode>((readStorage(THEME_KEY, 'light') as ThemeMode) || 'light');
  isDark = $state<boolean>(false);
  palette = $state<PaletteKey>('cobalt');
  privacyMode = $state<boolean>(readStorage(PRIVACY_KEY) === 'on');
  autoPrivacyBlur = $state<boolean>(readStorage(AUTO_PRIVACY_BLUR_KEY) === '1');

  selectedYear = $state<number>(billingPeriod().year);
  hasRemoteUpdate = $state<boolean>(false);
  isSyncing = $state<boolean>(false);
  isBooting = $state<boolean>(true);
  online = $state<boolean>(typeof navigator !== 'undefined' ? navigator.onLine : true);
  pendingQueueCount = $state<number>(0);
  lastSyncedAt = $state<string | null>(null);
  lastAutoBackupAt = $state<string | null>(null);
  runtimeInfo = $state<RuntimeInfo | null>(null);
  groupsLoading = $state<boolean>(false);

  private booted = false;
  private loadSeq = 0;
  private maskedOnBlur = false;
  private cleanups: Array<() => void> = [];

  constructor() {
    const savedPalette = readStorage(PALETTE_KEY, 'cobalt') as PaletteKey;
    this.palette = VALID_PALETTES.includes(savedPalette) ? savedPalette : 'cobalt';
  }

  get appVersion(): string {
    return this.runtimeInfo?.version || '1.2.0';
  }

  get viewLabel(): string {
    switch (this.activeView) {
      case 'iuran': return 'Status Iuran';
      case 'history': return 'Riwayat Kas';
      case 'stats': return 'Statistik';
      case 'cash-report': return 'Laporan Kas';
      case 'master': return 'Master Data';
      case 'offline-queue': return 'Antrean Offline';
      case 'audit': return 'Audit Log';
      case 'settings': return 'Pengaturan & Backup';
    }
  }

  isGroupUnlocked(gid: string): boolean {
    return appStore.isSuperAdmin || Boolean(getGroupSession(gid));
  }

  applyAppearance(): void {
    if (typeof document === 'undefined') return;
    const prefersDark = typeof window !== 'undefined' && Boolean(window.matchMedia?.('(prefers-color-scheme: dark)').matches);
    const dark = this.themeMode === 'dark' || (this.themeMode === 'auto' && prefersDark);
    this.isDark = dark;
    document.body.classList.toggle('dark-mode', dark);
    document.body.dataset.palette = this.palette;
    document.body.classList.toggle('privacy-mode', this.privacyMode);
    const metaTheme = document.querySelector<HTMLMetaElement>('meta[name="theme-color"]');
    if (metaTheme) {
      const bg = getComputedStyle(document.body).getPropertyValue('--bg-color').trim();
      if (bg) metaTheme.content = bg;
    }
  }

  setThemeMode(mode: ThemeMode): void {
    this.themeMode = mode;
    writeStorage(THEME_KEY, mode);
    this.applyAppearance();
  }

  toggleTheme(): void {
    this.setThemeMode(this.isDark ? 'light' : 'dark');
  }

  setPalette(next: PaletteKey): void {
    if (!VALID_PALETTES.includes(next)) return;
    this.palette = next;
    writeStorage(PALETTE_KEY, next);
    this.applyAppearance();
  }

  togglePrivacy(explicit?: boolean): void {
    this.maskedOnBlur = false;
    this.privacyMode = explicit !== undefined ? explicit : !this.privacyMode;
    writeStorage(PRIVACY_KEY, this.privacyMode ? 'on' : 'off');
    this.applyAppearance();
  }

  setAutoPrivacyBlur(enabled: boolean): void {
    this.autoPrivacyBlur = Boolean(enabled);
    writeStorage(AUTO_PRIVACY_BLUR_KEY, this.autoPrivacyBlur ? '1' : '0');
    if (!this.autoPrivacyBlur && this.maskedOnBlur) {
      this.applyBlurPrivacy(true);
    }
  }

  applyBlurPrivacy(focused: boolean): void {
    if (!focused) {
      if (!this.autoPrivacyBlur || this.privacyMode) return;
      this.maskedOnBlur = true;
      this.privacyMode = true;
      this.applyAppearance();
      return;
    }
    if (!this.maskedOnBlur) return;
    this.maskedOnBlur = false;
    this.privacyMode = readStorage(PRIVACY_KEY) === 'on';
    this.applyAppearance();
  }

  toggleSidebar(): void {
    this.sidebarCollapsed = !this.sidebarCollapsed;
    writeStorage(SIDEBAR_KEY, this.sidebarCollapsed ? '1' : '0');
  }

  setView(view: DesktopView): void {
    if (view === 'master' && !appStore.isAdminView) {
      showToast('Masuk sebagai pengurus untuk mengelola Master Data.', 'warning');
      this.openAdminLogin();
      return;
    }
    if (view === 'audit' && !appStore.isSuperAdminView) {
      showToast('Audit Log hanya tersedia untuk Super Admin.', 'warning');
      return;
    }
    this.activeView = view;
  }

  setYear(year: number): void {
    if (!Number.isInteger(year) || year < 2000 || year > 2100) return;
    this.selectedYear = year;
    setCurrentRekapYear(year);
  }

  openReceipt(trxId: string): void {
    if (!trxId) return;
    this.inspector = { kind: 'receipt', trxId };
  }

  openMember(memberId: string, quickPayMonthIdx?: number, quickPayYear?: number): void {
    if (!memberId) return;
    this.inspector = { kind: 'member', memberId, quickPayMonthIdx, quickPayYear };
  }

  openComposer(tab: 'iuran' | 'operasional' = 'iuran'): void {
    if (!appStore.isAdminView) {
      this.openAdminLogin();
      return;
    }
    if (!appStore.activeGroupId) {
      showToast('Pilih grup kas terlebih dahulu.', 'warning');
      return;
    }
    this.inspector = { kind: 'composer', tab };
  }

  openEditTransaction(trxId: string): void {
    if (!appStore.isAdminView) {
      this.openAdminLogin();
      return;
    }
    this.inspector = { kind: 'edit-trx', trxId };
  }

  closeInspector(): void {
    this.inspector = { kind: 'none' };
  }

  openAdminLogin(): void {
    this.authModal = { kind: 'admin-login' };
  }

  closeAuthModal(): void {
    this.authModal = { kind: 'none' };
  }

  toggleCommandPalette(open?: boolean): void {
    this.commandPaletteOpen = open !== undefined ? open : !this.commandPaletteOpen;
  }

  syncWindowTitle(): void {
    const gid = getActiveGroupId();
    const groupName = gid ? (getGroupName(gid) || readStorage(ACTIVE_GROUP_NAME_KEY)) : '';
    const title = groupName ? `Finkas — ${groupName}` : 'Finkas';
    if (typeof document !== 'undefined') document.title = title;
    if (isNativeApp()) {
      void nativeSetWindowTitle(title).catch(() => {});
    }
  }

  async refreshQueueCount(): Promise<void> {
    const gid = getActiveGroupId();
    if (!gid) {
      this.pendingQueueCount = 0;
      return;
    }
    this.pendingQueueCount = await countQueuedTransactions(gid);
  }

  async refreshAutoBackupMeta(): Promise<void> {
    if (!isNativeApp() || this.runtimeInfo?.isDesktop === false) {
      this.lastAutoBackupAt = null;
      return;
    }
    try {
      const cfg = await nativeAutoBackupGetConfig();
      const gid = getActiveGroupId();
      this.lastAutoBackupAt = gid ? (cfg.lastBackupAtByGroup?.[gid] ?? null) : null;
    } catch {
      this.lastAutoBackupAt = null;
    }
  }

  async loadGroups(): Promise<void> {
    this.groupsLoading = true;
    try {
      const list = await fetchGroupsApi();
      setGroups(list);
      this.syncWindowTitle();
    } catch {
      // Keep existing group list if offline
    } finally {
      this.groupsLoading = false;
    }
  }

  async selectGroup(gid: string, options?: { forceReload?: boolean }): Promise<void> {
    const found = getGroups().find((g) => g.id === gid);
    if (!found) {
      showToast('Grup kas tidak ditemukan.', 'error');
      return;
    }

    if (!this.isGroupUnlocked(gid)) {
      this.authModal = { kind: 'group-pin', groupId: found.id, groupName: found.nama };
      return;
    }

    const currentActive = getActiveGroupId();
    if (currentActive === gid && appStore.transaksi.length > 0 && !options?.forceReload) {
      this.syncWindowTitle();
      return;
    }

    this.loadSeq += 1;

    // Group-scoped admin session only covers its own group; switching drops it cleanly.
    if (currentActive && currentActive !== gid && getIsAdminSession() && !getIsSuperAdmin()) {
      const adminToken = getAdminSession();
      if (adminToken && getGroupSession(currentActive) === adminToken) {
        clearGroupSession(currentActive);
      }
      clearAdminSession({ preserveGroupSessions: true });
    }

    writeStorage(ACTIVE_GROUP_NAME_KEY, found.nama);
    writeStorage(GROUP_OPEN_KEY, '1');
    setActiveGroupId(gid);
    this.inspector = { kind: 'none' };
    this.syncWindowTitle();
    await this.refreshQueueCount();
    await this.refreshAutoBackupMeta();
    await this.loadActiveGroupData(true);
  }

  async submitGroupPin(groupId: string, pin: string): Promise<{ ok: boolean; message: string }> {
    const clean = String(pin || '').replace(/\D/g, '').slice(0, 4);
    if (clean.length !== 4) {
      return { ok: false, message: 'Masukkan 4 angka PIN grup.' };
    }
    const res = await apiPost<{ sessionToken?: string }>(API.VERIFY_PIN, { groupId, pin: clean });
    if (!res) {
      return { ok: false, message: 'Tidak dapat terhubung ke server.' };
    }
    if (!res.status || !res.data?.sessionToken) {
      return { ok: false, message: res.message || 'PIN grup salah.' };
    }
    await setGroupSession(groupId, res.data.sessionToken);
    appStore.syncFromCore();
    this.authModal = { kind: 'none' };
    showToast('Grup berhasil dibuka.', 'success');
    await this.selectGroup(groupId);
    return { ok: true, message: 'Berhasil' };
  }

  async submitAdminLogin(email: string, password: string): Promise<{ ok: boolean; message: string }> {
    const res = await loginAdminApi(email, password, getActiveGroupId());
    if (!res.status) {
      return { ok: false, message: res.message || 'Email atau password salah.' };
    }
    appStore.syncFromCore();
    this.authModal = { kind: 'none' };
    showToast(`Masuk sebagai ${appStore.isSuperAdmin ? 'Super Admin' : 'Pengurus'}.`, 'success');

    const targetGid = res.data?.groupId || getActiveGroupId();
    if (targetGid && getGroups().some((g) => g.id === targetGid)) {
      await this.selectGroup(targetGid, { forceReload: true });
    } else if (getActiveGroupId()) {
      await this.loadActiveGroupData(true);
    }
    return { ok: true, message: 'Berhasil' };
  }

  async logoutAdmin(): Promise<void> {
    const confirmed = await confirmAction('Keluar dari sesi pengurus? Sesi grup di perangkat ini juga akan ditutup.', 'Keluar Pengurus');
    if (!confirmed) return;
    await logoutAdminApi();
    resetLedgerState({ clearActiveGroup: false });
    this.inspector = { kind: 'none' };
    if (this.activeView === 'master' || this.activeView === 'audit') {
      this.activeView = 'iuran';
    }
    appStore.syncFromCore();
    showToast('Sesi pengurus telah diakhiri.', 'info');
  }

  toggleAdminPreview(): void {
    if (!appStore.isAdminSession) {
      this.openAdminLogin();
      return;
    }
    const next = appStore.isAdminView ? 'anggota' : 'admin';
    setAdminViewMode(next);
    if (next === 'anggota' && (this.activeView === 'master' || this.activeView === 'audit')) {
      this.activeView = 'iuran';
    }
    showToast(next === 'admin' ? 'Mode Pengurus aktif.' : 'Pratinjau tampilan Anggota aktif.', 'info');
  }

  async loadActiveGroupData(forceRemote = false, isUserInitiated = false): Promise<boolean> {
    const gid = getActiveGroupId();
    if (!gid) return false;

    const hasSession = Boolean(resolveSessionToken(gid, false));
    const hasCache = hasSession ? loadCache(gid) : false;
    if (hasCache && !forceRemote) {
      this.loadSeq += 1;
      this.isSyncing = false;
      await this.refreshQueueCount();
      return true;
    }

    const seq = ++this.loadSeq;
    this.isSyncing = true;
    try {
      const res = await fetchInitialData(gid);
      if (seq !== this.loadSeq || getActiveGroupId() !== gid) return false;

      if (res.status && res.data) {
        setState({
          anggota: res.data.anggota || [],
          kategori: res.data.kategori || [],
          transaksi: res.data.transaksi || [],
          skippedMonths: res.data.settings?.skippedMonths || [],
          kasStart: res.data.settings?.kasStart || '',
          paymentAccount: res.data.settings?.paymentAccount || null,
        });
        saveCache(gid);
        const marker = res.data.updatedAt || res.readMarker || new Date().toISOString();
        notifySynced(marker, res.groupId || gid);
        this.lastSyncedAt = marker;
        this.hasRemoteUpdate = false;
        this.syncWindowTitle();
        await this.refreshQueueCount();
        if (isNativeApp()) {
          void runAutoBackupIfDue(gid).then(() => this.refreshAutoBackupMeta()).catch(() => {});
        }
        if (isUserInitiated) {
          showToast('Data kas berhasil disinkronkan.', 'success');
        }
        return true;
      }

      if (res.unauthorized) {
        clearCache(gid);
        clearGroupSession(gid);
        resetLedgerState({ clearActiveGroup: false });
        const name = getGroupName(gid);
        showToast(res.message || 'Sesi berakhir. Masukkan PIN grup atau login ulang.', 'warning');
        this.authModal = { kind: 'group-pin', groupId: gid, groupName: name };
        return false;
      }

      if (isUserInitiated) {
        showToast(hasCache ? 'Server sibuk: menampilkan data cache lokal.' : (res.message || 'Gagal memuat data kas.'), 'warning');
      }
      return false;
    } catch {
      if (seq !== this.loadSeq || getActiveGroupId() !== gid) return false;
      if (isUserInitiated) {
        showToast(hasCache ? 'Offline: menampilkan data cache lokal.' : 'Tidak dapat terhubung ke server.', 'warning');
      }
      return false;
    } finally {
      if (seq === this.loadSeq) {
        this.isSyncing = false;
      }
    }
  }

  async syncNow(): Promise<void> {
    if (!getActiveGroupId()) {
      await this.loadGroups();
      showToast('Daftar grup diperbarui.', 'info');
      return;
    }
    if (isOnline() && getIsAdminSession() && this.pendingQueueCount > 0) {
      await syncOfflineTransactions(() => {
        void this.loadActiveGroupData(true, false);
      });
    }
    await this.loadActiveGroupData(true, true);
  }

  async checkUpdates(): Promise<void> {
    if (!isNativeApp()) {
      showToast('Pemeriksaan pembaruan hanya tersedia di aplikasi desktop Finkas.', 'info');
      return;
    }
    try {
      const info = await nativeCheckUpdate();
      if (!info.available) {
        showToast(`Finkas v${info.currentVersion} sudah versi terbaru.`, 'success');
        return;
      }
      const latest = info.latestVersion || 'terbaru';
      if (info.canInstallInApp) {
        const shouldInstall = await confirmAction(
          `Versi baru Finkas v${latest} tersedia (saat ini v${info.currentVersion}). Unduh, pasang, dan mulai ulang aplikasi sekarang?`,
          'Pembaruan Siap Dipasang'
        );
        if (shouldInstall) {
          showToast('Mengunduh dan memasang pembaruan…', 'info');
          await nativeInstallUpdate();
        }
        return;
      }
      const openRelease = await confirmAction(
        `Versi baru Finkas v${latest} tersedia (saat ini v${info.currentVersion}). Buka halaman rilis sekarang?`,
        'Pembaruan Tersedia'
      );
      if (openRelease && info.releaseUrl) {
        await nativeOpenExternal(info.releaseUrl);
      }
    } catch {
      showToast('Gagal memeriksa pembaruan saat ini.', 'error');
    }
  }

  async boot(): Promise<void> {
    if (this.booted) return;
    this.booted = true;
    this.isBooting = true;
    this.applyAppearance();

    try {
      if (isNativeApp()) {
        await Promise.all([primeNativeRuntime(), hydrateNativeSessions()]);
        this.runtimeInfo = getCachedRuntimeInfo();
        appStore.syncFromCore();
      }

      // Bind browser & native events
      const onOnline = () => {
        this.online = true;
        if (getActiveGroupId() && getIsAdminSession()) {
          void syncOfflineTransactions(() => {
            void this.loadActiveGroupData(true, false);
          });
        }
      };
      const onOffline = () => {
        this.online = false;
      };
      const onGroupChanged = () => {
        this.inspector = { kind: 'none' };
        this.syncWindowTitle();
        void this.refreshQueueCount();
        void this.refreshAutoBackupMeta();
      };
      const onQueueChanged = (e: Event) => {
        const detail = (e as CustomEvent<{ groupId?: string; pendingCount?: number }>).detail;
        if (!detail?.groupId || detail.groupId === getActiveGroupId()) {
          this.pendingQueueCount = Number(detail?.pendingCount ?? 0);
        }
      };
      const onBackupSaved = () => {
        void this.refreshAutoBackupMeta();
      };
      const onRequestRefresh = () => {
        void this.loadActiveGroupData(true, false);
      };
      const onOfflineSynced = () => {
        if (isNativeApp()) {
          void nativeNotify('Finkas — Sinkronisasi Selesai', 'Antrean transaksi offline berhasil dikirim ke server.').catch(() => {});
        }
        void this.refreshQueueCount();
        void this.loadActiveGroupData(true, false);
      };
      const onSessionExpired = () => {
        appStore.syncFromCore();
        if (this.inspector.kind === 'composer' || this.inspector.kind === 'edit-trx') {
          this.inspector = { kind: 'none' };
        }
        if (this.activeView === 'master' || this.activeView === 'audit') {
          this.activeView = 'iuran';
        }
        showToast('Sesi pengurus berakhir. Silakan masuk kembali.', 'warning');
      };

      const media = window.matchMedia?.('(prefers-color-scheme: dark)');
      const onSystemTheme = () => {
        if (this.themeMode === 'auto') this.applyAppearance();
      };
      const onWindowBlur = () => this.applyBlurPrivacy(false);
      const onWindowFocus = () => this.applyBlurPrivacy(true);

      window.addEventListener('online', onOnline);
      window.addEventListener('offline', onOffline);
      window.addEventListener('blur', onWindowBlur);
      window.addEventListener('focus', onWindowFocus);
      window.addEventListener('finkas:group-changed', onGroupChanged);
      window.addEventListener('finkas:queue-changed', onQueueChanged);
      window.addEventListener('finkas:request-refresh', onRequestRefresh);
      window.addEventListener('finkas:offline-synced', onOfflineSynced);
      window.addEventListener('finkas:session-expired', onSessionExpired);
      document.addEventListener('finkas:backup-saved', onBackupSaved);
      media?.addEventListener?.('change', onSystemTheme);

      this.cleanups.push(() => {
        window.removeEventListener('online', onOnline);
        window.removeEventListener('offline', onOffline);
        window.removeEventListener('blur', onWindowBlur);
        window.removeEventListener('focus', onWindowFocus);
        window.removeEventListener('finkas:group-changed', onGroupChanged);
        window.removeEventListener('finkas:queue-changed', onQueueChanged);
        window.removeEventListener('finkas:request-refresh', onRequestRefresh);
        window.removeEventListener('finkas:offline-synced', onOfflineSynced);
        window.removeEventListener('finkas:session-expired', onSessionExpired);
        document.removeEventListener('finkas:backup-saved', onBackupSaved);
        media?.removeEventListener?.('change', onSystemTheme);
      });

      if (isNativeApp()) {
        const unlistenTray = await onNativeEvent<'new-transaction' | 'sync' | 'toggle-privacy'>('finkas-tray-action', (action) => {
          if (action === 'new-transaction') this.openComposer('iuran');
          else if (action === 'sync') void this.syncNow();
          else if (action === 'toggle-privacy') this.togglePrivacy();
        }).catch(() => () => {});
        const unlistenFocus = await onNativeEvent<boolean>('finkas-window-focus', (focused) => {
          this.applyBlurPrivacy(Boolean(focused));
        }).catch(() => () => {});
        this.cleanups.push(unlistenTray, unlistenFocus);
      }

      initSync((hasUpdate) => {
        this.hasRemoteUpdate = hasUpdate;
      });

      await this.loadGroups();
      const savedGid = getActiveGroupId();
      if (savedGid && this.isGroupUnlocked(savedGid)) {
        this.syncWindowTitle();
        await this.refreshQueueCount();
        await this.refreshAutoBackupMeta();
        await this.loadActiveGroupData(true, false);
      } else {
        this.syncWindowTitle();
      }
    } finally {
      this.isBooting = false;
    }
  }

  destroy(): void {
    for (const fn of this.cleanups) fn();
    this.cleanups = [];
    this.booted = false;
  }
}

export const desktopStore = new DesktopStore();
