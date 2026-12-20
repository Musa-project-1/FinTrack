<script lang="ts">
  import { desktopStore } from '../lib/desktop-store.svelte';

  let email = $state('');
  let password = $state('');
  let pin = $state('');
  let busy = $state(false);
  let errorMsg = $state('');

  $effect(() => {
    // Reset form whenever modal state changes
    void desktopStore.authModal;
    email = '';
    password = '';
    pin = '';
    errorMsg = '';
    busy = false;
  });

  const onSubmitAdmin = async (e: SubmitEvent) => {
    e.preventDefault();
    if (busy) return;
    busy = true;
    errorMsg = '';
    try {
      const res = await desktopStore.submitAdminLogin(email, password);
      if (!res.ok) errorMsg = res.message;
    } finally {
      busy = false;
    }
  };

  const onSubmitPin = async (e: SubmitEvent) => {
    e.preventDefault();
    if (busy || desktopStore.authModal.kind !== 'group-pin') return;
    busy = true;
    errorMsg = '';
    try {
      const res = await desktopStore.submitGroupPin(desktopStore.authModal.groupId, pin);
      if (!res.ok) {
        errorMsg = res.message;
        pin = '';
      }
    } finally {
      busy = false;
    }
  };
</script>

{#if desktopStore.authModal.kind !== 'none'}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="desk-overlay"
    onclick={(e) => { if (e.target === e.currentTarget) desktopStore.closeAuthModal(); }}
    onkeydown={(e) => { if (e.key === 'Escape') desktopStore.closeAuthModal(); }}
  >
    {#if desktopStore.authModal.kind === 'admin-login'}
      <form class="auth-dialog" onsubmit={onSubmitAdmin} aria-label="Masuk Pengurus">
        <div style="display: flex; align-items: center; justify-content: space-between;">
          <div>
            <h2 style="font-size: 16px; font-weight: 800;">Masuk Pengurus Kas</h2>
            <p style="font-size: 12.5px; color: var(--text-muted);">
              Otentikasi server untuk mencatat, mengedit, dan mem-backup kas.
            </p>
          </div>
          <button type="button" class="icon-btn" onclick={() => desktopStore.closeAuthModal()} aria-label="Tutup">
            <i class="ph ph-x" aria-hidden="true"></i>
          </button>
        </div>

        <div class="form-field">
          <label for="native-admin-email">Email Pengurus</label>
          <input
            id="native-admin-email"
            class="desk-input"
            type="email"
            autocomplete="username"
            bind:value={email}
            placeholder="admin@finkas.id"
          />
        </div>

        <div class="form-field">
          <label for="native-admin-password">Kata Sandi</label>
          <input
            id="native-admin-password"
            class="desk-input"
            type="password"
            autocomplete="current-password"
            required
            bind:value={password}
            placeholder="Masukkan kata sandi"
          />
        </div>

        {#if errorMsg}
          <div class="chip danger" style="border-radius: 9px; padding: 7px 10px; white-space: normal;">
            {errorMsg}
          </div>
        {/if}

        <div style="display: flex; justify-content: flex-end; gap: 8px;">
          <button type="button" class="btn" onclick={() => desktopStore.closeAuthModal()}>Batal</button>
          <button type="submit" class="btn btn-primary" disabled={busy}>
            {busy ? 'Memverifikasi…' : 'Masuk'}
          </button>
        </div>
      </form>
    {:else if desktopStore.authModal.kind === 'group-pin'}
      <form class="auth-dialog" onsubmit={onSubmitPin} aria-label="PIN Grup">
        <div style="display: flex; align-items: center; justify-content: space-between;">
          <div>
            <h2 style="font-size: 16px; font-weight: 800;">Buka Grup: {desktopStore.authModal.groupName}</h2>
            <p style="font-size: 12.5px; color: var(--text-muted);">
              Masukkan 4 digit PIN untuk membuka buku kas grup ini.
            </p>
          </div>
          <button type="button" class="icon-btn" onclick={() => desktopStore.closeAuthModal()} aria-label="Tutup">
            <i class="ph ph-x" aria-hidden="true"></i>
          </button>
        </div>

        <div class="form-field">
          <label for="native-group-pin">PIN Grup (4 Angka)</label>
          <input
            id="native-group-pin"
            class="desk-input tabular"
            type="password"
            inputmode="numeric"
            maxlength="4"
            required
            bind:value={pin}
            placeholder="••••"
            style="font-size: 20px; letter-spacing: 0.4em; text-align: center; height: 44px;"
          />
        </div>

        {#if errorMsg}
          <div class="chip danger" style="border-radius: 9px; padding: 7px 10px; white-space: normal;">
            {errorMsg}
          </div>
        {/if}

        <div style="display: flex; justify-content: flex-end; gap: 8px;">
          <button type="button" class="btn" onclick={() => desktopStore.closeAuthModal()}>Batal</button>
          <button type="submit" class="btn btn-primary" disabled={busy || pin.replace(/\D/g, '').length < 4}>
            {busy ? 'Memeriksa…' : 'Buka Grup'}
          </button>
        </div>
      </form>
    {/if}
  </div>
{/if}
