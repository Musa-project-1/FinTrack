(() => {
  'use strict';

  const GOOGLE_CLIENT_ID = '837369279315-f8s1pp1c16gtoili3104bn5qv9nd0385.apps.googleusercontent.com';
  const GOOGLE_SDK_SRC = 'https://accounts.google.com/gsi/client';
  const STATE_RE = /^[0-9a-f]{32,128}$/;

  const statusEl = document.getElementById('native-auth-status');
  const bridgePill = document.getElementById('native-auth-bridge-pill');
  const bridgeLabel = document.getElementById('native-auth-bridge-label');
  const stepsEl = /** @type {HTMLOListElement | null} */ (document.getElementById('native-auth-steps'));
  const portEl = document.getElementById('native-auth-port');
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

  /** @param {boolean} busy @param {string} label @param {boolean} [showSpinner] */
  const setBusy = (busy, label, showSpinner = busy) => {
    if (btn) {
      btn.disabled = busy;
      btn.classList.toggle('is-busy', showSpinner);
      btn.setAttribute('aria-busy', String(showSpinner));
    }
    if (btnLabel && label) btnLabel.textContent = label;
  };

  /** @param {'1' | '2' | '3'} step @param {boolean} [invalid] */
  const setStep = (step, invalid = false) => {
    if (!stepsEl) return;
    stepsEl.dataset.step = step;
    stepsEl.classList.toggle('is-invalid', invalid);
  };

  /** @param {'active' | 'invalid' | 'sent'} stateName @param {string} label */
  const setBridgeState = (stateName, label) => {
    if (bridgePill) {
      bridgePill.classList.remove('is-invalid', 'is-sent');
      if (stateName === 'invalid') bridgePill.classList.add('is-invalid');
      if (stateName === 'sent') bridgePill.classList.add('is-sent');
    }
    if (bridgeLabel) bridgeLabel.textContent = label;
  };

  const params = new URLSearchParams(window.location.search || '');
  const rawPort = (params.get('port') || '').trim();
  const state = (params.get('state') || '').trim().toLowerCase();
  const port = /^\d{4,5}$/.test(rawPort) ? Number(rawPort) : 0;
  const paramsValid = Number.isInteger(port) && port >= 1024 && port <= 65535 && STATE_RE.test(state);

  if (!paramsValid) {
    if (portEl) portEl.textContent = 'Loopback lokal';
    setBridgeState('invalid', 'Tautan Invalid');
    setStep('1', true);
    setBusy(true, 'Tautan tidak valid', false);
    setStatus('error', 'Parameter autentikasi dari Finkas Native tidak valid atau kedaluwarsa. Tutup tab ini lalu klik ulang "Masuk dengan Google" dari aplikasi Finkas.');
    return;
  }

  if (portEl) portEl.textContent = `127.0.0.1:${port}`;
  setBridgeState('active', 'Bridge Aktif');
  setStep('1');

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
      setStep('1');
      setStatus('error', 'Komponen pengiriman tidak tersedia.');
      setBusy(false, 'Lanjutkan dengan Google');
      return;
    }
    setStep('3');
    setBridgeState('sent', 'Terkirim');
    setStatus('success', 'Akun Google terverifikasi. Mengirim sesi ke Finkas Native…');
    setBusy(true, 'Menghubungkan ke aplikasi…');
    form.action = `http://127.0.0.1:${port}/callback`;
    tokenInput.value = accessToken;
    stateInput.value = state;
    form.submit();
  };

  /** @type {{ requestAccessToken(options: { prompt: string }): void } | null} */
  let tokenClient = null;
  let sdkLoading = false;

  /**
   * Preload Google Identity Services and build the token client ahead of the
   * user click so `requestAccessToken` runs synchronously inside the click
   * gesture (avoiding browser popup blockers).
   */
  const prepareGoogleClient = async () => {
    if (tokenClient || sdkLoading) return;
    sdkLoading = true;
    setBusy(true, 'Menyiapkan Google Sign-In…');
    try {
      await loadGoogleSdk();
      const oauth2 = window.google?.accounts?.oauth2;
      if (!oauth2) {
        throw new Error('Layanan Google Sign-In tidak tersedia. Periksa koneksi internet Anda.');
      }
      tokenClient = oauth2.initTokenClient({
        client_id: GOOGLE_CLIENT_ID,
        scope: 'email profile openid',
        callback: (response) => {
          if (response?.error) {
            setStep('1');
            setStatus('error', response.error_description || `Login Google dibatalkan (${response.error}).`);
            setBusy(false, 'Coba Lagi dengan Google');
            return;
          }
          if (!response?.access_token) {
            setStep('1');
            setStatus('error', 'Token otentikasi tidak diterima dari Google.');
            setBusy(false, 'Coba Lagi dengan Google');
            return;
          }
          deliverToNative(response.access_token);
        },
        error_callback: (err) => {
          const kind = err?.type || '';
          const msg = kind === 'popup_failed_to_open'
            ? 'Jendela popup Google diblokir oleh browser. Izinkan popup untuk finkas.vercel.app lalu klik Coba Lagi.'
            : kind === 'popup_closed'
              ? 'Jendela login Google ditutup sebelum selesai. Klik tombol di bawah untuk mencoba lagi.'
              : (err?.message || 'Jendela Google ditutup sebelum selesai.');
          setStep('1');
          setStatus('error', msg);
          setBusy(false, 'Coba Lagi dengan Google');
        }
      });
      setStep('1');
      setBusy(false, 'Lanjutkan dengan Google');
    } catch (err) {
      setStep('1');
      setStatus(
        'error',
        err instanceof Error
          ? err.message
          : 'Gagal memuat Google Sign-In. Periksa koneksi atau nonaktifkan pemblokir skrip lalu coba lagi.'
      );
      setBusy(false, 'Muat Ulang Google Sign-In');
    } finally {
      sdkLoading = false;
    }
  };

  void prepareGoogleClient();

  btn?.addEventListener('click', () => {
    if (!tokenClient) {
      void prepareGoogleClient();
      return;
    }
    setStep('2');
    setBusy(true, 'Membuka Google Sign-In…');
    setStatus('info', 'Pilih akun Google Super Admin pada jendela popup Google.');
    try {
      // Must be called synchronously inside the click handler to keep browser user activation.
      tokenClient.requestAccessToken({ prompt: 'select_account' });
    } catch (err) {
      setStep('1');
      setStatus('error', err instanceof Error ? err.message : 'Gagal membuka jendela Google Sign-In.');
      setBusy(false, 'Coba Lagi dengan Google');
    }
  });
})();
