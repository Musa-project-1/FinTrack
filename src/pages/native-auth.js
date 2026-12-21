(() => {
  'use strict';

  const GOOGLE_CLIENT_ID = '837369279315-f8s1pp1c16gtoili3104bn5qv9nd0385.apps.googleusercontent.com';
  const GOOGLE_SDK_SRC = 'https://accounts.google.com/gsi/client';
  const STATE_RE = /^[0-9a-f]{32,128}$/;

  const statusEl = document.getElementById('native-auth-status');
  const btn = /** @type {HTMLButtonElement | null} */ (document.getElementById('btn-native-google'));
  const btnLabel = document.getElementById('btn-native-google-label');
  const form = /** @type {HTMLFormElement | null} */ (document.getElementById('native-auth-form'));
  const tokenInput = /** @type {HTMLInputElement | null} */ (document.getElementById('native-auth-token'));
  const stateInput = /** @type {HTMLInputElement | null} */ (document.getElementById('native-auth-state'));

  /** @param {'info' | 'error' | 'success'} tone @param {string} message */
  const setStatus = (tone, message) => {
    if (!statusEl) return;
    statusEl.className = `status is-visible is-${tone}`;
    statusEl.textContent = message;
  };

  /** @param {boolean} busy @param {string} label */
  const setBusy = (busy, label) => {
    if (btn) btn.disabled = busy;
    if (btnLabel && label) btnLabel.textContent = label;
  };

  const params = new URLSearchParams(window.location.search || '');
  const rawPort = (params.get('port') || '').trim();
  const state = (params.get('state') || '').trim().toLowerCase();
  const port = /^\d{4,5}$/.test(rawPort) ? Number(rawPort) : 0;
  const paramsValid = Number.isInteger(port) && port >= 1024 && port <= 65535 && STATE_RE.test(state);

  if (!paramsValid) {
    setBusy(true, 'Tautan tidak valid');
    setStatus('error', 'Parameter autentikasi dari Finkas Native tidak valid atau kedaluwarsa. Tutup tab ini lalu klik ulang "Masuk dengan Google" dari aplikasi Finkas.');
    return;
  }

  /** @returns {Promise<void>} */
  const loadGoogleSdk = () => new Promise((resolve, reject) => {
    if (window.google?.accounts?.oauth2) {
      resolve(undefined);
      return;
    }
    const existing = document.querySelector('script[src*="accounts.google.com/gsi/client"]');
    if (existing) {
      existing.addEventListener('load', () => resolve(undefined), { once: true });
      existing.addEventListener('error', () => reject(new Error('Gagal memuat Google Sign-In SDK.')), { once: true });
      return;
    }
    const script = document.createElement('script');
    script.src = GOOGLE_SDK_SRC;
    script.async = true;
    script.defer = true;
    script.referrerPolicy = 'no-referrer';
    script.onload = () => resolve(undefined);
    script.onerror = () => reject(new Error('Gagal memuat Google Sign-In SDK.'));
    document.head.appendChild(script);
  });

  /** @param {string} accessToken */
  const deliverToNative = (accessToken) => {
    if (!form || !tokenInput || !stateInput) {
      setStatus('error', 'Komponen pengiriman tidak tersedia.');
      setBusy(false, 'Lanjutkan dengan Google');
      return;
    }
    setStatus('success', 'Akun Google terverifikasi. Mengirim sesi ke Finkas Native…');
    setBusy(true, 'Menghubungkan ke aplikasi…');
    form.action = `http://127.0.0.1:${port}/callback`;
    tokenInput.value = accessToken;
    stateInput.value = state;
    form.submit();
  };

  btn?.addEventListener('click', async () => {
    setBusy(true, 'Membuka Google Sign-In…');
    setStatus('info', 'Pilih akun Google Super Admin pada jendela popup Google.');
    try {
      await loadGoogleSdk();
      const oauth2 = window.google?.accounts?.oauth2;
      if (!oauth2) {
        throw new Error('Layanan Google Sign-In tidak tersedia. Periksa koneksi internet Anda.');
      }
      const client = oauth2.initTokenClient({
        client_id: GOOGLE_CLIENT_ID,
        scope: 'email profile openid',
        callback: (response) => {
          if (response?.error) {
            setStatus('error', response.error_description || `Login Google dibatalkan (${response.error}).`);
            setBusy(false, 'Coba Lagi dengan Google');
            return;
          }
          if (!response?.access_token) {
            setStatus('error', 'Token otentikasi tidak diterima dari Google.');
            setBusy(false, 'Coba Lagi dengan Google');
            return;
          }
          deliverToNative(response.access_token);
        },
        error_callback: (err) => {
          setStatus('error', err?.message || 'Jendela Google ditutup sebelum selesai.');
          setBusy(false, 'Coba Lagi dengan Google');
        }
      });
      client.requestAccessToken({ prompt: 'select_account' });
    } catch (err) {
      setStatus('error', err instanceof Error ? err.message : 'Gagal memulai autentikasi Google.');
      setBusy(false, 'Coba Lagi dengan Google');
    }
  });
})();
