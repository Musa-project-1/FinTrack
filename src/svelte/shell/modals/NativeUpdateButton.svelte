<script lang="ts">
  import { confirmAction, isNativeApp, nativeCheckUpdate, nativeInstallUpdate, nativeOpenExternal } from 'finkas/core/native-bridge';
  import { showToast } from 'finkas/core/utils';

  let busy = $state(false);
  async function checkUpdate() {
    if (!isNativeApp() || busy) return;
    busy = true;
    try {
      const result = await nativeCheckUpdate();
      if (!result.available) {
        showToast(`Finkas sudah menggunakan versi terbaru (v${result.currentVersion}).`, 'success');
        return;
      }
      const message = `Finkas v${result.latestVersion?.replace(/^v/i, '')} tersedia.`;
      if (!result.canInstallInApp) {
        showToast(message, 'info', { action: {
          label: 'Unduh Rilis',
          onClick: () => { void nativeOpenExternal(result.releaseUrl).catch(() => showToast('Gagal membuka rilis.', 'error')); }
        } });
      } else if (await confirmAction(`${message} Pasang dan mulai ulang aplikasi sekarang?`, 'Pembaruan Aplikasi')) {
        if (!await nativeInstallUpdate()) showToast('Pembaruan tidak lagi tersedia.', 'info');
      }
    } catch {
      showToast('Pembaruan gagal. Periksa koneksi dan coba lagi.', 'error');
    } finally {
      busy = false;
    }
  }
</script>

<button class="btn btn-secondary" type="button" disabled={busy} aria-busy={busy} onclick={checkUpdate}>
  <i class="ph ph-arrows-clockwise" aria-hidden="true"></i>
  {busy ? 'Memproses…' : 'Periksa Pembaruan'}
</button>
