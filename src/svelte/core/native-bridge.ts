import type { ApiResponse } from './api-client';
import type { OfflineItem } from './offline-store';

type NativeWindow = Window & {
  __TAURI_INTERNALS__?: {
    invoke<T>(command: string, args?: object): Promise<T>;
    transformCallback?<T>(callback: (event: { payload: T }) => void): number;
    unregisterCallback?(id: number): void;
  };
  __TAURI_EVENT_PLUGIN_INTERNALS__?: { unregisterListener(event: string, id: number): void };
};

const internals = () => (window as NativeWindow).__TAURI_INTERNALS__;
export const isNativeApp = (): boolean =>
  typeof window !== 'undefined' && typeof internals()?.invoke === 'function';

const invoke = <T>(command: string, args?: object) => internals()!.invoke<T>(command, args);

export interface RuntimeInfo {
  platform: string;
  version: string;
  apiBaseUrl: string;
  publicOrigin: string;
  isDesktop: boolean;
  vaultMode: 'os-keyring' | 'private-file';
  updaterSigned: boolean;
}

let runtime: Promise<RuntimeInfo> | undefined;
let cachedRuntime: RuntimeInfo | null = null;
export const getCachedRuntimeInfo = () => cachedRuntime;
let publicOrigin = 'https://finkas.vercel.app';

export const nativeRuntimeInfo = () => runtime ??= invoke<RuntimeInfo>('finkas_runtime_info')
  .then(info => {
    publicOrigin = info.publicOrigin || publicOrigin;
    cachedRuntime = info;
    return info;
  })
  .catch(error => {
    runtime = undefined;
    throw error;
  });

export async function primeNativeRuntime(): Promise<void> {
  if (isNativeApp()) await nativeRuntimeInfo().catch(() => console.warn('[finkas] Runtime info unavailable'));
}

export const getPublicOrigin = () => isNativeApp() ? publicOrigin : window.location.origin;

export async function nativeApiPost<T>(endpoint: string, body: object): Promise<ApiResponse<T> | null> {
  const result = await invoke<{ reachable: boolean, response: ApiResponse<T> | null }>('finkas_api_post', { endpoint, body });
  return result?.reachable ? result.response : null;
}

export const nativeOfflineAdd = (item: object) => invoke<number>('finkas_offline_add', { item });
export const nativeOfflineList = (groupId?: string) =>
  invoke<OfflineItem[]>('finkas_offline_list', { groupId: groupId ?? null });
export const nativeOfflineDelete = (id: number) => invoke<void>('finkas_offline_delete', { id });

type VaultKey = 'admin_session' | 'group_sessions' | 'admin_role' | 'admin_email' | 'admin_view_mode';
export const nativeVaultGet = (key: VaultKey) => invoke<string | null>('finkas_vault_get', { key });
export const nativeVaultSet = (key: VaultKey, value: string) => invoke<void>('finkas_vault_set', { key, value });
export const nativeVaultDelete = (key: VaultKey) => invoke<void>('finkas_vault_delete', { key });

export function fileToBase64(file: Blob) {
  return new Promise<string>((resolve, reject) => {
    if (typeof FileReader === 'undefined') {
      return reject(new Error('FileReader API tidak didukung pada lingkungan ini.'));
    }

    const reader = new FileReader();
    reader.onload = () => {
      const result = reader.result;
      if (typeof result === 'string') {
        const commaIdx = result.indexOf(',');
        resolve(commaIdx !== -1 ? result.slice(commaIdx + 1).trim() : result.trim());
      } else {
        reject(new Error('Gagal membaca data berkas sebagai base64 string.'));
      }
    };
    reader.onerror = () => reject(new Error('Terjadi kesalahan saat membaca berkas.'));
    reader.readAsDataURL(file);
  });
}

export const nativeSaveFile = (filename: string, contentBase64: string, mimeType: string) =>
  invoke<{ saved: boolean, path: string | null }>('finkas_save_file', { filename, contentBase64, mimeType });

export const nativeSaveBlob = async (filename: string, blob: Blob, mimeType: string) =>
  nativeSaveFile(filename, await fileToBase64(blob), mimeType);

export const nativeSaveText = (filename: string, text: string, mimeType: string) =>
  nativeSaveBlob(filename, new Blob([text], { type: mimeType }), mimeType);

export const nativePrintHtml = (title: string, html: string) =>
  invoke<{ opened: boolean, path: string }>('finkas_print_html', { title, html });
export const nativeOpenExternal = (url: string) => invoke<void>('finkas_open_external', { url });
export const nativeClipboardWrite = (text: string) => invoke<void>('finkas_clipboard_write', { text });
export const writeClipboardText = (text: string) =>
  isNativeApp() ? nativeClipboardWrite(text) : navigator.clipboard.writeText(text);
export const nativeConfirm = (title: string, message: string) =>
  invoke<boolean>('finkas_confirm', { title, message });
export const confirmAction = (message: string, title = 'Finkas') =>
  isNativeApp() ? nativeConfirm(title, message).catch(() => false) : window.confirm(message);

export const nativeSetWindowTitle = (title: string) => invoke<void>('finkas_set_window_title', { title });
export const nativeRevealFile = (path: string) => invoke<boolean>('finkas_reveal_file', { path });
export const nativeNotify = (title: string, body: string) => invoke<boolean>('finkas_notify', { title, body });

export interface AutoBackupConfig {
  enabled: boolean;
  folder: string | null;
  intervalHours: number;
  maxFiles: number;
  lastBackupAtByGroup: Record<string, string>;
}

export const nativeAutoBackupGetConfig = () => invoke<AutoBackupConfig>('finkas_auto_backup_get_config');
export const nativeAutoBackupPickFolder = () => invoke<string | null>('finkas_auto_backup_pick_folder');
export const nativeAutoBackupSetConfig = ({ enabled, folder, intervalHours, maxFiles }: Omit<AutoBackupConfig, 'lastBackupAtByGroup'>) =>
  invoke<AutoBackupConfig>('finkas_auto_backup_set_config', { enabled, folder, intervalHours, maxFiles });
export const nativeAutoBackupRun = (groupId: string, snapshotJson: string) =>
  invoke<{ savedPath: string; prunedCount: number; timestamp: string }>('finkas_auto_backup_run', { groupId, snapshotJson });

export const nativeCheckUpdate = () => invoke<{
  available: boolean;
  currentVersion: string;
  latestVersion: string | null;
  releaseUrl: string;
  notes: string | null;
  canInstallInApp: boolean;
}>('finkas_check_update');
export const nativeInstallUpdate = () => invoke<boolean>('finkas_install_update');

export async function onNativeEvent<T>(event: string, handler: (payload: T) => void): Promise<() => void> {
  const api = isNativeApp() && internals();
  if (!api || !api.transformCallback) return () => {};
  const callback = api.transformCallback<T>(({ payload }) => handler(payload));
  try {
    const eventId = await api.invoke<number>('plugin:event|listen', { event, target: { kind: 'Any' }, handler: callback });
    return () => {
      (window as NativeWindow).__TAURI_EVENT_PLUGIN_INTERNALS__?.unregisterListener(event, eventId);
      api.unregisterCallback?.(callback);
      void api.invoke('plugin:event|unlisten', { event, eventId }).catch(() => {});
    };
  } catch (error) {
    api.unregisterCallback?.(callback);
    throw error;
  }
}
