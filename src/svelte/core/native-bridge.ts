import type { ApiResponse } from './api-client';
import type { OfflineItem } from './offline-store';

type NativeWindow = Window & {
  __TAURI_INTERNALS__?: { invoke<T>(command: string, args?: object): Promise<T> };
};

const internals = () => (window as NativeWindow).__TAURI_INTERNALS__;
export const isNativeApp = (): boolean =>
  typeof window !== 'undefined' && typeof internals()?.invoke === 'function';

const invoke = <T>(command: string, args?: object) => internals()!.invoke<T>(command, args);

interface RuntimeInfo {
  platform: string;
  version: string;
  apiBaseUrl: string;
  publicOrigin: string;
}

let runtime: Promise<RuntimeInfo> | undefined;
let publicOrigin = 'https://finkas.vercel.app';

export const nativeRuntimeInfo = () => runtime ??= invoke<RuntimeInfo>('finkas_runtime_info')
  .then(info => {
    publicOrigin = info.publicOrigin || publicOrigin;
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
