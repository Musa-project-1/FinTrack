<script lang="ts">
  import { API } from 'finkas/core/config';
  import {
    addSuperAdminApi,
    fetchSuperAdminsApi,
    removeSuperAdminApi,
  } from 'finkas/core/api-auth';
  import { apiPost } from 'finkas/core/api-client';
  import { billingPeriod } from 'finkas/core/dues';
  import { deliverMutation, generateTempId } from 'finkas/core/mutation';
  import { confirmAction } from 'finkas/core/native-bridge';
  import { isUnsyncedTempId } from 'finkas/core/offline';
  import { normalizePaymentAccount, validatePaymentAccount } from 'finkas/core/payment-account';
  import {
    getActiveGroupId,
    getAdminSession,
    getGroups,
    getState,
    notifyStateChange,
    resetLedgerState,
    saveCache,
    setGroups,
  } from 'finkas/core/state';
  import { showToast } from 'finkas/core/utils';
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import type { Anggota, ArusTipe, Kategori } from '../../../src/types/finkas';
  import { desktopStore } from '../lib/desktop-store.svelte';
  import { openExternalSafe } from '../lib/ledger-exports';

  type MasterTab = 'anggota' | 'kategori' | 'aturan' | 'grup';

  let activeTab = $state<MasterTab>('anggota');
  let busy = $state(false);

  // ── Anggota state ───────────────────────────────────────────────
  let memberSearch = $state('');
  let newMemberName = $state('');
  let newMemberWa = $state('');
  let editingMemberId = $state('');
  let editMemberName = $state('');
  let editMemberWa = $state('');
  let editMemberStatus = $state<'Aktif' | 'Nonaktif'>('Aktif');

  let filteredMembers = $derived.by(() => {
    const q = memberSearch.trim().toLowerCase();
    const list = [...appStore.anggota].sort((a, b) => a.Nama_Anggota.localeCompare(b.Nama_Anggota));
    if (!q) return list;
    return list.filter(
      (a) =>
        a.Nama_Anggota.toLowerCase().includes(q) ||
        a.ID_Anggota.toLowerCase().includes(q) ||
        (a.Nomor_WA || '').toLowerCase().includes(q)
    );
  });

  const cleanWaDigits = (raw?: string) => {
    const d = String(raw || '').replace(/\D/g, '');
    if (!d) return '';
    return d.startsWith('0') ? `62${d.slice(1)}` : d;
  };

  const openWaChat = async (phone?: string) => {
    const digits = cleanWaDigits(phone);
    if (!digits || digits.length < 8) {
      showToast('Nomor WhatsApp anggota belum valid.', 'warning');
      return;
    }
    try {
      await openExternalSafe(`https://wa.me/${digits}`);
    } catch {
      showToast('Gagal membuka WhatsApp.', 'error');
    }
  };

  const startEditMember = (ang: Anggota) => {
    if (isUnsyncedTempId(ang.ID_Anggota)) {
      showToast('Anggota ini belum tersinkron ke server. Sinkronkan dulu sebelum mengubah.', 'warning');
      return;
    }
    editingMemberId = ang.ID_Anggota;
    editMemberName = ang.Nama_Anggota;
    editMemberWa = ang.Nomor_WA || '';
    editMemberStatus = ang.Status_Aktif === 'Nonaktif' ? 'Nonaktif' : 'Aktif';
  };

  const cancelEditMember = () => {
    editingMemberId = '';
    editMemberName = '';
    editMemberWa = '';
  };

  const onAddMember = async (e: SubmitEvent) => {
    e.preventDefault();
    if (busy) return;
    const gid = getActiveGroupId();
    if (!gid) return;
    const nama = newMemberName.trim().slice(0, 80);
    const noWa = newMemberWa.replace(/\D/g, '').slice(0, 20);
    if (nama.length < 2) {
      showToast('Nama anggota minimal 2 karakter.', 'warning');
      return;
    }
    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'tambahAnggota',
        groupId: gid,
        nama,
        noWa,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal menambah anggota.', 'error');
        return;
      }
      const core = getState();
      if (!delivered) {
        core.anggota.push({
          ID_Anggota: generateTempId('ANG'),
          Nama_Anggota: nama,
          Nomor_WA: noWa,
          Status_Aktif: 'Aktif',
          Tanggal_Gabung: new Date().toISOString(),
          groupId: gid,
        });
        notifyStateChange();
        saveCache(gid);
        showToast('Anggota baru disimpan ke antrean offline.', 'info');
      } else {
        const doc = result.data as Partial<Anggota> | undefined;
        core.anggota.push({
          ID_Anggota: doc?.ID_Anggota || generateTempId('ANG'),
          Nama_Anggota: doc?.Nama_Anggota || nama,
          Nomor_WA: doc?.Nomor_WA ?? noWa,
          Status_Aktif: doc?.Status_Aktif === 'Nonaktif' ? 'Nonaktif' : 'Aktif',
          Tanggal_Gabung: doc?.Tanggal_Gabung || new Date().toISOString(),
          groupId: gid,
        });
        notifyStateChange();
        saveCache(gid);
        showToast(`Anggota "${nama}" berhasil ditambahkan.`, 'success');
        void desktopStore.loadActiveGroupData(true, false);
      }
      newMemberName = '';
      newMemberWa = '';
    } finally {
      busy = false;
    }
  };

  const onSaveEditMember = async (ang: Anggota) => {
    if (busy) return;
    const gid = getActiveGroupId();
    if (!gid) return;
    if (isUnsyncedTempId(ang.ID_Anggota)) {
      showToast('Tunggu anggota tersinkron sebelum menyimpan perubahan.', 'warning');
      return;
    }
    const nama = editMemberName.trim().slice(0, 80);
    const noWa = editMemberWa.replace(/\D/g, '').slice(0, 20);
    if (nama.length < 2) {
      showToast('Nama anggota minimal 2 karakter.', 'warning');
      return;
    }
    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'updateStatusAnggota',
        groupId: gid,
        idAnggota: ang.ID_Anggota,
        statusAktif: editMemberStatus,
        nama,
        noWa,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal memperbarui anggota.', 'error');
        return;
      }
      const target = getState().anggota.find((a) => a.ID_Anggota === ang.ID_Anggota);
      if (target) {
        target.Nama_Anggota = nama;
        target.Nomor_WA = noWa;
        target.Status_Aktif = editMemberStatus;
      }
      notifyStateChange();
      saveCache(gid);
      cancelEditMember();
      showToast(
        delivered ? 'Data anggota berhasil diperbarui.' : 'Perubahan anggota disimpan ke antrean offline.',
        delivered ? 'success' : 'info'
      );
      if (delivered) void desktopStore.loadActiveGroupData(true, false);
    } finally {
      busy = false;
    }
  };

  const onDeleteMember = async (ang: Anggota) => {
    if (busy) return;
    const gid = getActiveGroupId();
    if (!gid) return;
    if (isUnsyncedTempId(ang.ID_Anggota)) {
      showToast('Anggota belum tersinkron ke server. Hapus dari Antrean Offline jika batal.', 'warning');
      return;
    }
    const confirmed = await confirmAction(
      `Hapus anggota "${ang.Nama_Anggota}" (${ang.ID_Anggota})? Server akan menolak jika masih memiliki riwayat transaksi.`,
      'Hapus Anggota'
    );
    if (!confirmed) return;
    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'hapusAnggota',
        groupId: gid,
        id: ang.ID_Anggota,
        idAnggota: ang.ID_Anggota,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal menghapus anggota.', 'error');
        return;
      }
      if (delivered) {
        const core = getState();
        core.anggota = core.anggota.filter((a) => a.ID_Anggota !== ang.ID_Anggota);
        notifyStateChange();
        saveCache(gid);
        showToast(`Anggota "${ang.Nama_Anggota}" dihapus.`, 'success');
        void desktopStore.loadActiveGroupData(true, false);
      } else {
        showToast('Penghapusan anggota dimasukkan ke antrean offline.', 'info');
      }
    } finally {
      busy = false;
    }
  };

  // ── Kategori state ──────────────────────────────────────────────
  let newCategoryName = $state('');
  let newCategoryType = $state<ArusTipe>('Masuk');

  let incomeCategories = $derived(
    appStore.kategori.filter((k) => k.Tipe === 'Masuk').sort((a, b) => a.Nama_Kategori.localeCompare(b.Nama_Kategori))
  );
  let expenseCategories = $derived(
    appStore.kategori.filter((k) => k.Tipe === 'Keluar').sort((a, b) => a.Nama_Kategori.localeCompare(b.Nama_Kategori))
  );

  const onAddCategory = async (e: SubmitEvent) => {
    e.preventDefault();
    if (busy) return;
    const gid = getActiveGroupId();
    if (!gid) return;
    const nama = newCategoryName.trim().slice(0, 60);
    if (!nama) {
      showToast('Nama kategori wajib diisi.', 'warning');
      return;
    }
    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'tambahKategori',
        groupId: gid,
        nama,
        tipe: newCategoryType,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal menambah kategori.', 'error');
        return;
      }
      const core = getState();
      const doc = result?.data as Partial<Kategori> | undefined;
      core.kategori.push({
        ID_Kategori: doc?.ID_Kategori || generateTempId(newCategoryType === 'Masuk' ? 'KAT-M' : 'KAT-K'),
        Nama_Kategori: doc?.Nama_Kategori || nama,
        Tipe: newCategoryType,
        groupId: gid,
      });
      notifyStateChange();
      saveCache(gid);
      newCategoryName = '';
      showToast(
        delivered ? `Kategori "${nama}" ditambahkan.` : 'Kategori baru disimpan ke antrean offline.',
        delivered ? 'success' : 'info'
      );
      if (delivered) void desktopStore.loadActiveGroupData(true, false);
    } finally {
      busy = false;
    }
  };

  const onDeleteCategory = async (kat: Kategori) => {
    if (busy) return;
    const gid = getActiveGroupId();
    if (!gid) return;
    if (isUnsyncedTempId(kat.ID_Kategori)) {
      showToast('Kategori belum tersinkron ke server.', 'warning');
      return;
    }
    const confirmed = await confirmAction(
      `Hapus kategori "${kat.Nama_Kategori}"? Server akan menolak jika masih dipakai transaksi.`,
      'Hapus Kategori'
    );
    if (!confirmed) return;
    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'hapusKategori',
        groupId: gid,
        id: kat.ID_Kategori,
        idKategori: kat.ID_Kategori,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal menghapus kategori.', 'error');
        return;
      }
      if (delivered) {
        const core = getState();
        core.kategori = core.kategori.filter((k) => k.ID_Kategori !== kat.ID_Kategori);
        notifyStateChange();
        saveCache(gid);
        showToast(`Kategori "${kat.Nama_Kategori}" dihapus.`, 'success');
        void desktopStore.loadActiveGroupData(true, false);
      } else {
        showToast('Penghapusan kategori dimasukkan ke antrean offline.', 'info');
      }
    } finally {
      busy = false;
    }
  };

  // ── Aturan Kas & Rekening state ─────────────────────────────────
  const mmYyyyToMonthInput = (val: string) => {
    const m = /^(0[1-9]|1[0-2])-(\d{4})$/.exec(String(val || '').trim());
    return m ? `${m[2]}-${m[1]}` : '';
  };

  const monthInputToMmYyyy = (val: string) => {
    const m = /^(\d{4})-(0[1-9]|1[0-2])$/.exec(String(val || '').trim());
    return m ? `${m[2]}-${m[1]}` : '';
  };

  let kasStartInput = $state('');
  let skipMonthInput = $state('');
  let bankInput = $state('');
  let numberInput = $state('');
  let holderInput = $state('');
  let whatsappInput = $state('');
  let lastSyncedRulesGroup = $state('');

  $effect(() => {
    const gid = appStore.activeGroupId;
    const rev = appStore.revision;
    if (gid !== lastSyncedRulesGroup || rev === 1) {
      lastSyncedRulesGroup = gid;
      kasStartInput = mmYyyyToMonthInput(appStore.kasStart);
      bankInput = appStore.paymentAccount?.bank || '';
      numberInput = appStore.paymentAccount?.number || '';
      holderInput = appStore.paymentAccount?.holder || '';
      whatsappInput = appStore.paymentAccount?.whatsapp || '';
    }
  });

  const onSaveKasStart = async (clear = false) => {
    if (busy) return;
    const gid = getActiveGroupId();
    if (!gid) return;
    let formatted = '';
    if (!clear) {
      formatted = monthInputToMmYyyy(kasStartInput);
      if (!formatted) {
        showToast('Pilih bulan & tahun mulai kas terlebih dahulu.', 'warning');
        return;
      }
      const [mm, yyyy] = formatted.split('-').map(Number);
      const wib = billingPeriod(new Date());
      if (yyyy > wib.year || (yyyy === wib.year && mm > wib.monthIndex + 1)) {
        showToast('Awal kas tidak boleh melewati bulan berjalan (WIB).', 'warning');
        return;
      }
    }
    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'setKasStart',
        groupId: gid,
        kasStart: formatted,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal memperbarui awal mulai kas.', 'error');
        return;
      }
      const serverValue = delivered
        ? String((result.data as { kasStart?: string } | undefined)?.kasStart ?? formatted)
        : formatted;
      getState().kasStart = serverValue;
      kasStartInput = mmYyyyToMonthInput(serverValue);
      notifyStateChange();
      saveCache(gid);
      showToast(
        delivered
          ? serverValue
            ? `Awal mulai kas ditetapkan ke ${serverValue}.`
            : 'Awal mulai kas dikembalikan ke bawaan.'
          : 'Perubahan awal kas disimpan ke antrean offline.',
        delivered ? 'success' : 'info'
      );
      if (delivered) void desktopStore.loadActiveGroupData(true, false);
    } finally {
      busy = false;
    }
  };

  const onAddSkippedMonth = async () => {
    if (busy) return;
    const gid = getActiveGroupId();
    if (!gid) return;
    const month = monthInputToMmYyyy(skipMonthInput);
    if (!month) {
      showToast('Pilih bulan libur terlebih dahulu.', 'warning');
      return;
    }
    const confirmed = await confirmAction(
      `Bebaskan semua anggota dari kewajiban iuran bulan ${month}?`,
      'Tambah Bulan Libur'
    );
    if (!confirmed) return;
    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'addSkippedMonth',
        groupId: gid,
        month,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal menambahkan bulan libur.', 'error');
        return;
      }
      const core = getState();
      const updated = delivered
        ? (result.data as { skippedMonths?: string[] } | undefined)?.skippedMonths
        : undefined;
      if (Array.isArray(updated)) {
        core.skippedMonths = updated;
      } else if (!core.skippedMonths.includes(month)) {
        core.skippedMonths = [...core.skippedMonths, month];
      }
      skipMonthInput = '';
      notifyStateChange();
      saveCache(gid);
      showToast(
        delivered ? `Bulan libur ${month} ditambahkan.` : `Bulan libur ${month} disimpan ke antrean offline.`,
        delivered ? 'success' : 'info'
      );
    } finally {
      busy = false;
    }
  };

  const onRemoveSkippedMonth = async (month: string) => {
    if (busy) return;
    const gid = getActiveGroupId();
    if (!gid) return;
    const confirmed = await confirmAction(
      `Hapus status libur untuk bulan ${month}? Kewajiban iuran akan kembali dihitung.`,
      'Hapus Bulan Libur'
    );
    if (!confirmed) return;
    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'removeSkippedMonth',
        groupId: gid,
        month,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal menghapus bulan libur.', 'error');
        return;
      }
      const core = getState();
      const updated = delivered
        ? (result.data as { skippedMonths?: string[] } | undefined)?.skippedMonths
        : undefined;
      core.skippedMonths = Array.isArray(updated)
        ? updated
        : core.skippedMonths.filter((m) => m !== month);
      notifyStateChange();
      saveCache(gid);
      showToast(
        delivered ? `Bulan libur ${month} dihapus.` : `Penghapusan ${month} disimpan ke antrean offline.`,
        delivered ? 'success' : 'info'
      );
    } finally {
      busy = false;
    }
  };

  const onSavePaymentAccount = async (e: SubmitEvent) => {
    e.preventDefault();
    if (busy) return;
    const gid = getActiveGroupId();
    if (!gid) return;
    const raw = {
      bank: bankInput,
      number: numberInput,
      holder: holderInput,
      whatsapp: whatsappInput,
    };
    const err = validatePaymentAccount(raw);
    if (err) {
      showToast(err, 'warning');
      return;
    }
    const normalized = normalizePaymentAccount(raw);
    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'setPaymentAccount',
        groupId: gid,
        paymentAccount: normalized,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal menyimpan rekening kas.', 'error');
        return;
      }
      const saved = delivered
        ? ((result.data as { paymentAccount?: typeof normalized } | undefined)?.paymentAccount ?? normalized)
        : normalized;
      getState().paymentAccount = saved;
      bankInput = saved.bank;
      numberInput = saved.number;
      holderInput = saved.holder;
      whatsappInput = saved.whatsapp;
      notifyStateChange();
      saveCache(gid);
      showToast(
        delivered ? 'Informasi rekening kas disimpan.' : 'Perubahan rekening disimpan ke antrean offline.',
        delivered ? 'success' : 'info'
      );
    } finally {
      busy = false;
    }
  };

  // ── Super Admin: Grup & Whitelist ───────────────────────────────
  let groupAdminBusy = $state(false);
  let adminGroups = $state<Array<{ id: string; nama: string; dibuat?: string }>>([]);
  let newGroupName = $state('');
  let newGroupPin = $state('');
  let newGroupSkipAdmin = $state(false);
  let newGroupAdminEmail = $state('');
  let newGroupAdminPassword = $state('');

  let managingGroupId = $state('');
  let manageMode = $state<'rename' | 'pin' | 'creds' | ''>('');
  let manageRenameVal = $state('');
  let managePinVal = $state('');
  let manageEmailVal = $state('');
  let managePassVal = $state('');

  let superAdmins = $state<Array<{ email: string; isPrimary: boolean }>>([]);
  let newSuperAdminEmail = $state('');
  let loadedSuperTab = $state(false);

  const loadGroupAdminData = async () => {
    if (!appStore.isSuperAdmin) return;
    groupAdminBusy = true;
    try {
      const [grpRes, saRes] = await Promise.all([
        apiPost<
          | { groups?: Array<{ id: string; nama: string; dibuat?: string }> }
          | Array<{ id: string; nama: string; dibuat?: string }>
        >(API.GROUP_ADMIN, {
          action: 'list',
          sessionToken: getAdminSession(),
        }),
        fetchSuperAdminsApi(),
      ]);
      const nextGroups = Array.isArray(grpRes?.data) ? grpRes.data : grpRes?.data?.groups;
      if (grpRes?.status && Array.isArray(nextGroups)) {
        adminGroups = nextGroups;
        setGroups(nextGroups);
      } else {
        adminGroups = [...getGroups()];
      }
      if (saRes?.status && Array.isArray(saRes.data)) {
        superAdmins = saRes.data;
      }
      loadedSuperTab = true;
    } finally {
      groupAdminBusy = false;
    }
  };

  $effect(() => {
    if (activeTab === 'grup' && appStore.isSuperAdmin && !loadedSuperTab) {
      void loadGroupAdminData();
    }
    if (activeTab === 'grup' && !appStore.isSuperAdmin) {
      activeTab = 'anggota';
    }
  });

  const onCreateGroup = async (e: SubmitEvent) => {
    e.preventDefault();
    if (groupAdminBusy) return;
    const nama = newGroupName.trim();
    const pin = newGroupPin.replace(/\D/g, '').slice(0, 4);
    if (nama.length < 3) {
      showToast('Nama grup minimal 3 karakter.', 'warning');
      return;
    }
    if (pin.length !== 4) {
      showToast('PIN grup harus 4 angka.', 'warning');
      return;
    }
    if (!newGroupSkipAdmin && (newGroupAdminPassword.length < 6 || newGroupAdminPassword.length > 128)) {
      showToast('Password admin grup harus 6–128 karakter.', 'warning');
      return;
    }
    groupAdminBusy = true;
    try {
      const res = await apiPost<{ id: string; nama: string; pin: string }>(API.GROUP_ADMIN, {
        action: 'create',
        nama,
        pin,
        skipAdmin: newGroupSkipAdmin,
        adminEmail: newGroupSkipAdmin ? '' : newGroupAdminEmail.trim().toLowerCase(),
        adminPassword: newGroupSkipAdmin ? '' : newGroupAdminPassword,
        sessionToken: getAdminSession(),
      });
      if (!res?.status) {
        showToast(res?.message || 'Gagal membuat grup baru.', 'error');
        return;
      }
      newGroupName = '';
      newGroupPin = '';
      newGroupAdminEmail = '';
      newGroupAdminPassword = '';
      newGroupSkipAdmin = false;
      showToast(res.message || `Grup "${nama}" berhasil dibuat.`, 'success');
      await loadGroupAdminData();
    } finally {
      groupAdminBusy = false;
    }
  };

  const openManageGroup = (gid: string, mode: 'rename' | 'pin' | 'creds', currentName = '') => {
    managingGroupId = gid;
    manageMode = mode;
    manageRenameVal = currentName;
    managePinVal = '';
    manageEmailVal = '';
    managePassVal = '';
  };

  const onSubmitManageGroup = async (e: SubmitEvent) => {
    e.preventDefault();
    if (!managingGroupId || !manageMode || groupAdminBusy) return;
    let payload: Record<string, unknown> = {
      groupId: managingGroupId,
      sessionToken: getAdminSession(),
    };
    if (manageMode === 'rename') {
      const nama = manageRenameVal.trim();
      if (nama.length < 3) {
        showToast('Nama grup minimal 3 karakter.', 'warning');
        return;
      }
      payload = { ...payload, action: 'rename', nama };
    } else if (manageMode === 'pin') {
      const pin = managePinVal.replace(/\D/g, '').slice(0, 4);
      if (pin.length !== 4) {
        showToast('PIN grup harus 4 angka.', 'warning');
        return;
      }
      payload = { ...payload, action: 'set-pin', pin };
    } else if (manageMode === 'creds') {
      if (managePassVal.length < 6 || managePassVal.length > 128) {
        showToast('Password admin harus 6–128 karakter.', 'warning');
        return;
      }
      payload = {
        ...payload,
        action: 'set-admin-credential',
        adminEmail: manageEmailVal.trim().toLowerCase(),
        adminPassword: managePassVal,
      };
    }

    groupAdminBusy = true;
    try {
      const res = await apiPost(API.GROUP_ADMIN, payload);
      if (!res?.status) {
        showToast(res?.message || 'Gagal memperbarui grup.', 'error');
        return;
      }
      showToast(res.message || 'Pengaturan grup diperbarui.', 'success');
      managingGroupId = '';
      manageMode = '';
      await loadGroupAdminData();
      desktopStore.syncWindowTitle();
    } finally {
      groupAdminBusy = false;
    }
  };

  const onDeleteGroup = async (gid: string, nama: string) => {
    if (gid === 'utama') {
      showToast('Grup utama tidak dapat dihapus.', 'warning');
      return;
    }
    const confirmed = await confirmAction(
      `HAPUS PERMANEN grup "${nama}" (${gid}) beserta seluruh anggotanya, kategori, dan riwayat transaksi? Tindakan ini tidak dapat dibatalkan.`,
      'Hapus Grup Kas'
    );
    if (!confirmed) return;
    groupAdminBusy = true;
    try {
      const res = await apiPost(API.GROUP_ADMIN, {
        action: 'remove',
        groupId: gid,
        sessionToken: getAdminSession(),
      });
      if (!res?.status) {
        showToast(res?.message || 'Gagal menghapus grup.', 'error');
        return;
      }
      if (gid === getActiveGroupId()) {
        resetLedgerState({ clearActiveGroup: true });
        desktopStore.syncWindowTitle();
      }
      showToast(res.message || `Grup "${nama}" dihapus.`, 'success');
      await loadGroupAdminData();
    } finally {
      groupAdminBusy = false;
    }
  };

  const onAddSuperAdmin = async (e: SubmitEvent) => {
    e.preventDefault();
    const email = newSuperAdminEmail.trim().toLowerCase();
    if (!email || !email.includes('@')) {
      showToast('Masukkan alamat email yang valid.', 'warning');
      return;
    }
    groupAdminBusy = true;
    try {
      const res = await addSuperAdminApi(email);
      if (!res.status) {
        showToast(res.message || 'Gagal menambahkan Super Admin.', 'error');
        return;
      }
      newSuperAdminEmail = '';
      showToast(`Email ${email} ditambahkan ke whitelist Super Admin.`, 'success');
      await loadGroupAdminData();
    } finally {
      groupAdminBusy = false;
    }
  };

  const onRemoveSuperAdmin = async (email: string) => {
    const confirmed = await confirmAction(
      `Cabut akses Super Admin untuk ${email}?`,
      'Cabut Super Admin'
    );
    if (!confirmed) return;
    groupAdminBusy = true;
    try {
      const res = await removeSuperAdminApi(email);
      if (!res.status) {
        showToast(res.message || 'Gagal menghapus Super Admin.', 'error');
        return;
      }
      showToast(`Akses Super Admin untuk ${email} dicabut.`, 'success');
      await loadGroupAdminData();
    } finally {
      groupAdminBusy = false;
    }
  };
</script>

{#if !appStore.isAdminView}
  <div class="empty-state">
    <i class="ph-duotone ph-lock-key" aria-hidden="true"></i>
    <h3>Akses Pengurus Diperlukan</h3>
    <p>
      Pengelolaan Anggota, Kategori, Aturan Kas, dan Rekening Pembayaran hanya tersedia dalam mode Pengurus.
    </p>
    <button type="button" class="btn btn-primary" onclick={() => desktopStore.openAdminLogin()}>
      <i class="ph ph-sign-in" aria-hidden="true"></i>
      <span>Masuk Pengurus</span>
    </button>
  </div>
{:else}
  <div class="toolbar-row">
    <div class="toolbar-left">
      <h2 style="font-size: 16px; font-weight: 800;">Master Data</h2>
      <div class="pill-group" role="tablist" aria-label="Bagian Master Data">
        <button
          type="button"
          class="pill-btn"
          class:active={activeTab === 'anggota'}
          role="tab"
          aria-selected={activeTab === 'anggota'}
          onclick={() => { activeTab = 'anggota'; }}
        >
          <i class="ph ph-users" aria-hidden="true"></i>
          <span>Anggota</span>
          <span class="tabular">({appStore.anggota.length})</span>
        </button>
        <button
          type="button"
          class="pill-btn"
          class:active={activeTab === 'kategori'}
          role="tab"
          aria-selected={activeTab === 'kategori'}
          onclick={() => { activeTab = 'kategori'; }}
        >
          <i class="ph ph-tag" aria-hidden="true"></i>
          <span>Kategori</span>
          <span class="tabular">({appStore.kategori.length})</span>
        </button>
        <button
          type="button"
          class="pill-btn"
          class:active={activeTab === 'aturan'}
          role="tab"
          aria-selected={activeTab === 'aturan'}
          onclick={() => { activeTab = 'aturan'; }}
        >
          <i class="ph ph-bank" aria-hidden="true"></i>
          <span>Aturan Kas &amp; Rekening</span>
        </button>
        {#if appStore.isSuperAdmin}
          <button
            type="button"
            class="pill-btn"
            class:active={activeTab === 'grup'}
            role="tab"
            aria-selected={activeTab === 'grup'}
            onclick={() => { activeTab = 'grup'; }}
          >
            <i class="ph ph-crown" aria-hidden="true"></i>
            <span>Grup &amp; Super Admin</span>
          </button>
        {/if}
      </div>
    </div>
  </div>

  <!-- ── ANGGOTA ─────────────────────────────────────────────────── -->
  {#if activeTab === 'anggota'}
    <form class="desk-card desk-form-inline" onsubmit={onAddMember}>
      <div class="form-field" style="flex: 1; min-width: 180px;">
        <label for="master-new-ang-nama">Nama Anggota Baru</label>
        <input
          id="master-new-ang-nama"
          type="text"
          class="desk-input"
          placeholder="Contoh: Budi Santoso"
          maxlength="80"
          bind:value={newMemberName}
          required
        />
      </div>
      <div class="form-field" style="width: 190px;">
        <label for="master-new-ang-wa">Nomor WhatsApp (Opsional)</label>
        <input
          id="master-new-ang-wa"
          type="tel"
          class="desk-input tabular"
          placeholder="6281234567890"
          maxlength="20"
          bind:value={newMemberWa}
        />
      </div>
      <button type="submit" class="btn btn-primary" disabled={busy}>
        <i class="ph ph-user-plus" aria-hidden="true"></i>
        <span>Tambah Anggota</span>
      </button>
    </form>

    <div class="toolbar-row">
      <div class="search-wrap">
        <i class="ph ph-magnifying-glass" aria-hidden="true"></i>
        <input
          type="search"
          class="desk-input"
          placeholder="Cari nama, ID, atau WhatsApp…"
          aria-label="Cari anggota master"
          bind:value={memberSearch}
        />
      </div>
      <span class="chip tabular">{filteredMembers.length} / {appStore.anggota.length} anggota</span>
    </div>

    <div class="table-shell">
      {#if filteredMembers.length === 0}
        <div class="table-empty-msg">Tidak ada anggota yang sesuai.</div>
      {:else}
        <div class="table-scroll">
          <table class="ledger-table" aria-label="Daftar Master Anggota">
            <thead>
              <tr>
                <th>Anggota</th>
                <th style="width: 155px;">WhatsApp</th>
                <th style="width: 120px;">Status</th>
                <th class="num" style="width: 210px;">Aksi</th>
              </tr>
            </thead>
            <tbody>
              {#each filteredMembers as ang (ang.ID_Anggota)}
                {@const isEditing = editingMemberId === ang.ID_Anggota}
                {@const unsynced = isUnsyncedTempId(ang.ID_Anggota)}
                <tr class="no-row-pointer">
                  {#if isEditing}
                    <td>
                      <input
                        type="text"
                        class="desk-input"
                        style="width: 100%;"
                        maxlength="80"
                        bind:value={editMemberName}
                        aria-label="Edit nama anggota"
                      />
                    </td>
                    <td>
                      <input
                        type="tel"
                        class="desk-input tabular"
                        style="width: 100%;"
                        maxlength="20"
                        bind:value={editMemberWa}
                        aria-label="Edit WhatsApp anggota"
                      />
                    </td>
                    <td>
                      <select
                        class="desk-select"
                        style="width: 100%;"
                        bind:value={editMemberStatus}
                        aria-label="Edit status anggota"
                      >
                        <option value="Aktif">Aktif</option>
                        <option value="Nonaktif">Nonaktif</option>
                      </select>
                    </td>
                    <td class="num">
                      <div class="row-actions-end">
                        <button type="button" class="btn btn-sm" onclick={cancelEditMember}>Batal</button>
                        <button
                          type="button"
                          class="btn btn-sm btn-primary"
                          disabled={busy}
                          onclick={() => onSaveEditMember(ang)}
                        >
                          Simpan
                        </button>
                      </div>
                    </td>
                  {:else}
                    <td>
                      <div style="font-weight: 700;">{ang.Nama_Anggota}</div>
                      <div class="tabular" style="font-size: 11px; color: var(--text-faint);">
                        {ang.ID_Anggota}
                        {#if unsynced}
                          <span class="chip warn" style="margin-left: 6px; padding: 0 6px; font-size: 10px;">Tertunda</span>
                        {/if}
                      </div>
                    </td>
                    <td class="tabular" style="color: var(--text-muted);">
                      {#if ang.Nomor_WA}
                        <button
                          type="button"
                          class="link-inline-btn tabular"
                          onclick={() => openWaChat(ang.Nomor_WA)}
                          title="Buka chat WhatsApp"
                        >
                          <i class="ph ph-whatsapp-logo" aria-hidden="true"></i>
                          <span>{ang.Nomor_WA}</span>
                        </button>
                      {:else}
                        <span style="color: var(--text-faint);">—</span>
                      {/if}
                    </td>
                    <td>
                      <span class={ang.Status_Aktif === 'Nonaktif' ? 'chip' : 'chip paid'}>
                        {ang.Status_Aktif === 'Nonaktif' ? 'Nonaktif' : 'Aktif'}
                      </span>
                    </td>
                    <td class="num">
                      <div class="row-actions-end">
                        <button
                          type="button"
                          class="btn btn-sm"
                          onclick={() => desktopStore.openMember(ang.ID_Anggota)}
                          title="Lihat buku iuran"
                        >
                          Buku
                        </button>
                        <button
                          type="button"
                          class="btn btn-sm"
                          disabled={unsynced}
                          onclick={() => startEditMember(ang)}
                          title="Edit data anggota"
                        >
                          Edit
                        </button>
                        <button
                          type="button"
                          class="btn btn-sm btn-danger"
                          disabled={busy || unsynced}
                          onclick={() => onDeleteMember(ang)}
                          title="Hapus anggota"
                        >
                          Hapus
                        </button>
                      </div>
                    </td>
                  {/if}
                </tr>
              {/each}
            </tbody>
          </table>
        </div>
      {/if}
    </div>

  <!-- ── KATEGORI ────────────────────────────────────────────────── -->
  {:else if activeTab === 'kategori'}
    <form class="desk-card desk-form-inline" onsubmit={onAddCategory}>
      <div class="form-field" style="flex: 1; min-width: 200px;">
        <label for="master-new-kat-nama">Nama Kategori Baru</label>
        <input
          id="master-new-kat-nama"
          type="text"
          class="desk-input"
          placeholder="Contoh: Iuran Bulanan, Konsumsi Rapat"
          maxlength="60"
          bind:value={newCategoryName}
          required
        />
      </div>
      <div class="form-field" style="width: 170px;">
        <label for="master-new-kat-tipe">Arus Kas</label>
        <select id="master-new-kat-tipe" class="desk-select" bind:value={newCategoryType}>
          <option value="Masuk">Pemasukan (+)</option>
          <option value="Keluar">Pengeluaran (−)</option>
        </select>
      </div>
      <button type="submit" class="btn btn-primary" disabled={busy}>
        <i class="ph ph-plus" aria-hidden="true"></i>
        <span>Tambah Kategori</span>
      </button>
    </form>

    <div class="desk-split-2">
      <section class="table-shell">
        <div class="panel-head-row">
          <span class="insp-section-title" style="color: var(--income);">Pemasukan ({incomeCategories.length})</span>
        </div>
        {#if incomeCategories.length === 0}
          <div class="table-empty-msg">Belum ada kategori pemasukan.</div>
        {:else}
          <div class="desk-list-stack">
            {#each incomeCategories as kat (kat.ID_Kategori)}
              <div class="desk-list-item">
                <div>
                  <div style="font-weight: 700; font-size: 13px;">{kat.Nama_Kategori}</div>
                  <div class="tabular" style="font-size: 11px; color: var(--text-faint);">{kat.ID_Kategori}</div>
                </div>
                <button
                  type="button"
                  class="btn btn-sm btn-danger"
                  disabled={busy || isUnsyncedTempId(kat.ID_Kategori)}
                  onclick={() => onDeleteCategory(kat)}
                >
                  Hapus
                </button>
              </div>
            {/each}
          </div>
        {/if}
      </section>

      <section class="table-shell">
        <div class="panel-head-row">
          <span class="insp-section-title">Pengeluaran ({expenseCategories.length})</span>
        </div>
        {#if expenseCategories.length === 0}
          <div class="table-empty-msg">Belum ada kategori pengeluaran.</div>
        {:else}
          <div class="desk-list-stack">
            {#each expenseCategories as kat (kat.ID_Kategori)}
              <div class="desk-list-item">
                <div>
                  <div style="font-weight: 700; font-size: 13px;">{kat.Nama_Kategori}</div>
                  <div class="tabular" style="font-size: 11px; color: var(--text-faint);">{kat.ID_Kategori}</div>
                </div>
                <button
                  type="button"
                  class="btn btn-sm btn-danger"
                  disabled={busy || isUnsyncedTempId(kat.ID_Kategori)}
                  onclick={() => onDeleteCategory(kat)}
                >
                  Hapus
                </button>
              </div>
            {/each}
          </div>
        {/if}
      </section>
    </div>

  <!-- ── ATURAN KAS & REKENING ───────────────────────────────────── -->
  {:else if activeTab === 'aturan'}
    <div class="desk-split-2">
      <section class="desk-card desk-card-stack">
        <div>
          <h3 class="desk-card-title">Mulai Tagihan Kas</h3>
          <p class="desk-card-sub">
            Menentukan bulan pertama kewajiban iuran dihitung. Kosongkan untuk kembali ke bawaan sistem.
          </p>
        </div>

        <div class="desk-form-inline" style="padding: 0; border: 0; background: transparent;">
          <div class="form-field" style="flex: 1;">
            <label for="master-kas-start">Awal Kas (YYYY-MM)</label>
            <input
              id="master-kas-start"
              type="month"
              class="desk-input tabular"
              bind:value={kasStartInput}
            />
          </div>
          <button type="button" class="btn btn-primary" disabled={busy} onclick={() => onSaveKasStart(false)}>
            Simpan
          </button>
          {#if appStore.kasStart}
            <button type="button" class="btn" disabled={busy} onclick={() => onSaveKasStart(true)}>
              Reset
            </button>
          {/if}
        </div>
        <div style="font-size: 12px; color: var(--text-muted);">
          Nilai aktif saat ini: <strong class="tabular">{appStore.kasStart || 'Bawaan (Nov 2025)'}</strong>
        </div>

        <div class="desk-divider"></div>

        <div>
          <h3 class="desk-card-title">Bulan Libur Iuran</h3>
          <p class="desk-card-sub">
            Anggota dibebaskan dari tagihan pada bulan libur yang terdaftar di bawah.
          </p>
        </div>

        <div class="desk-form-inline" style="padding: 0; border: 0; background: transparent;">
          <div class="form-field" style="flex: 1;">
            <label for="master-skip-month">Tambah Bulan Libur</label>
            <input
              id="master-skip-month"
              type="month"
              class="desk-input tabular"
              bind:value={skipMonthInput}
            />
          </div>
          <button type="button" class="btn" disabled={busy} onclick={onAddSkippedMonth}>
            <i class="ph ph-calendar-x" aria-hidden="true"></i>
            <span>Tambah</span>
          </button>
        </div>

        {#if appStore.skippedMonths.length === 0}
          <div style="font-size: 12.5px; color: var(--text-faint);">Belum ada bulan libur yang ditetapkan.</div>
        {:else}
          <div style="display: flex; flex-wrap: wrap; gap: 6px;">
            {#each [...appStore.skippedMonths].sort() as month (month)}
              <span class="chip warn tabular" style="padding-right: 4px;">
                <span>{month}</span>
                <button
                  type="button"
                  class="chip-remove-btn"
                  aria-label={`Hapus bulan libur ${month}`}
                  disabled={busy}
                  onclick={() => onRemoveSkippedMonth(month)}
                >
                  <i class="ph ph-x" aria-hidden="true"></i>
                </button>
              </span>
            {/each}
          </div>
        {/if}
      </section>

      <section class="desk-card desk-card-stack">
        <div>
          <h3 class="desk-card-title">Rekening Pembayaran Grup</h3>
          <p class="desk-card-sub">
            Ditampilkan kepada anggota sebagai tujuan transfer iuran dan konfirmasi WhatsApp bendahara.
          </p>
        </div>

        <form class="desk-card-stack" onsubmit={onSavePaymentAccount}>
          <div class="form-field">
            <label for="master-pay-bank">Nama Bank / E-Wallet</label>
            <input
              id="master-pay-bank"
              type="text"
              class="desk-input"
              maxlength="60"
              placeholder="Contoh: BCA, Mandiri, Dana"
              bind:value={bankInput}
            />
          </div>
          <div class="form-field">
            <label for="master-pay-number">Nomor Rekening</label>
            <input
              id="master-pay-number"
              type="text"
              class="desk-input tabular"
              maxlength="40"
              placeholder="Angka saja tanpa titik"
              bind:value={numberInput}
            />
          </div>
          <div class="form-field">
            <label for="master-pay-holder">Nama Pemilik Rekening</label>
            <input
              id="master-pay-holder"
              type="text"
              class="desk-input"
              maxlength="80"
              placeholder="Nama lengkap sesuai buku tabungan"
              bind:value={holderInput}
            />
          </div>
          <div class="form-field">
            <label for="master-pay-wa">WhatsApp Bendahara</label>
            <input
              id="master-pay-wa"
              type="tel"
              class="desk-input tabular"
              maxlength="20"
              placeholder="6281234567890"
              bind:value={whatsappInput}
            />
          </div>
          <div>
            <button type="submit" class="btn btn-primary" disabled={busy}>
              <i class="ph ph-floppy-disk" aria-hidden="true"></i>
              <span>Simpan Rekening</span>
            </button>
          </div>
        </form>
      </section>
    </div>

  <!-- ── GRUP & SUPER ADMIN ──────────────────────────────────────── -->
  {:else if activeTab === 'grup' && appStore.isSuperAdmin}
    <div class="desk-split-2">
      <section class="desk-card desk-card-stack">
        <div class="toolbar-row">
          <div>
            <h3 class="desk-card-title">Daftar Grup Kas</h3>
            <p class="desk-card-sub">Kelola seluruh grup, PIN warga, dan kredensial admin grup.</p>
          </div>
          <button type="button" class="btn btn-sm" disabled={groupAdminBusy} onclick={loadGroupAdminData}>
            <i class="ph ph-arrows-clockwise" aria-hidden="true"></i>
            <span>Muat Ulang</span>
          </button>
        </div>

        <div class="desk-list-stack" style="border: 1px solid var(--border); border-radius: 10px;">
          {#each adminGroups as g (g.id)}
            <div class="desk-list-item">
              <div>
                <div style="font-weight: 700; font-size: 13px;">{g.nama}</div>
                <div class="tabular" style="font-size: 11px; color: var(--text-faint);">{g.id}</div>
              </div>
              <div class="row-actions-end">
                <button type="button" class="btn btn-sm" onclick={() => openManageGroup(g.id, 'rename', g.nama)}>Nama</button>
                <button type="button" class="btn btn-sm" onclick={() => openManageGroup(g.id, 'pin', g.nama)}>PIN</button>
                <button type="button" class="btn btn-sm" onclick={() => openManageGroup(g.id, 'creds', g.nama)}>Admin</button>
                <button
                  type="button"
                  class="btn btn-sm btn-danger"
                  disabled={g.id === 'utama' || groupAdminBusy}
                  title={g.id === 'utama' ? 'Grup utama dilindungi' : 'Hapus grup'}
                  onclick={() => onDeleteGroup(g.id, g.nama)}
                >
                  Hapus
                </button>
              </div>
            </div>
          {/each}
        </div>

        {#if managingGroupId && manageMode}
          <form class="insp-section" onsubmit={onSubmitManageGroup}>
            <div class="toolbar-row">
              <span class="insp-section-title">
                {manageMode === 'rename' ? 'Ubah Nama' : manageMode === 'pin' ? 'Ubah PIN' : 'Setel Kredensial Admin'} · {managingGroupId}
              </span>
              <button type="button" class="btn btn-sm" onclick={() => { managingGroupId = ''; manageMode = ''; }}>
                Tutup
              </button>
            </div>
            {#if manageMode === 'rename'}
              <div class="form-field">
                <label for="sa-rename">Nama Grup Baru</label>
                <input id="sa-rename" type="text" class="desk-input" maxlength="60" bind:value={manageRenameVal} required />
              </div>
            {:else if manageMode === 'pin'}
              <div class="form-field">
                <label for="sa-pin">PIN Warga Baru (4 angka)</label>
                <input id="sa-pin" type="text" class="desk-input tabular" maxlength="4" bind:value={managePinVal} required />
              </div>
            {:else}
              <div class="form-field">
                <label for="sa-email">Email Admin Grup (Opsional)</label>
                <input id="sa-email" type="email" class="desk-input" bind:value={manageEmailVal} />
              </div>
              <div class="form-field">
                <label for="sa-pass">Password Admin Baru (6–128 karakter)</label>
                <input id="sa-pass" type="password" class="desk-input" minlength="6" maxlength="128" bind:value={managePassVal} required />
              </div>
            {/if}
            <div>
              <button type="submit" class="btn btn-primary btn-sm" disabled={groupAdminBusy}>
                Simpan Perubahan
              </button>
            </div>
          </form>
        {/if}
      </section>

      <div class="desk-card-stack">
        <form class="desk-card desk-card-stack" onsubmit={onCreateGroup}>
          <h3 class="desk-card-title">Buat Grup Baru</h3>
          <div class="form-field">
            <label for="sa-new-grp-name">Nama Grup</label>
            <input id="sa-new-grp-name" type="text" class="desk-input" maxlength="60" placeholder="Contoh: Kas RT 05" bind:value={newGroupName} required />
          </div>
          <div class="form-field">
            <label for="sa-new-grp-pin">PIN Warga (4 angka)</label>
            <input id="sa-new-grp-pin" type="text" class="desk-input tabular" maxlength="4" placeholder="1234" bind:value={newGroupPin} required />
          </div>
          <label class="desk-check-row">
            <input type="checkbox" bind:checked={newGroupSkipAdmin} />
            <span>Lewati pembuatan admin grup (hanya Super Admin)</span>
          </label>
          {#if !newGroupSkipAdmin}
            <div class="form-field">
              <label for="sa-new-grp-email">Email Admin Grup (Opsional)</label>
              <input id="sa-new-grp-email" type="email" class="desk-input" bind:value={newGroupAdminEmail} />
            </div>
            <div class="form-field">
              <label for="sa-new-grp-pass">Password Admin Grup</label>
              <input id="sa-new-grp-pass" type="password" class="desk-input" minlength="6" maxlength="128" bind:value={newGroupAdminPassword} required />
            </div>
          {/if}
          <div>
            <button type="submit" class="btn btn-primary" disabled={groupAdminBusy}>
              <i class="ph ph-plus-circle" aria-hidden="true"></i>
              <span>Buat Grup</span>
            </button>
          </div>
        </form>

        <section class="desk-card desk-card-stack">
          <div>
            <h3 class="desk-card-title">Whitelist Super Admin</h3>
            <p class="desk-card-sub">Daftar email yang memiliki akses penuh lintas grup.</p>
          </div>
          <form class="desk-form-inline" style="padding: 0; border: 0; background: transparent;" onsubmit={onAddSuperAdmin}>
            <input
              type="email"
              class="desk-input"
              style="flex: 1;"
              placeholder="email@contoh.com"
              aria-label="Email Super Admin baru"
              bind:value={newSuperAdminEmail}
              required
            />
            <button type="submit" class="btn btn-sm btn-primary" disabled={groupAdminBusy}>Tambah</button>
          </form>
          <div class="desk-list-stack" style="border: 1px solid var(--border); border-radius: 10px;">
            {#if superAdmins.length === 0}
              <div class="table-empty-msg" style="padding: 16px;">Belum ada data whitelist.</div>
            {:else}
              {#each superAdmins as sa (sa.email)}
                <div class="desk-list-item">
                  <div style="font-size: 13px; font-weight: 600;">
                    {sa.email}
                    {#if sa.isPrimary}
                      <span class="chip paid" style="margin-left: 6px;">Utama</span>
                    {/if}
                  </div>
                  <button
                    type="button"
                    class="btn btn-sm btn-danger"
                    disabled={sa.isPrimary || groupAdminBusy}
                    onclick={() => onRemoveSuperAdmin(sa.email)}
                  >
                    Cabut
                  </button>
                </div>
              {/each}
            {/if}
          </div>
        </section>
      </div>
    </div>
  {/if}
{/if}
