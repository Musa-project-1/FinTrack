<script lang="ts">
  import { untrack } from 'svelte';
  import { DEFAULT_MONTHLY_FEE, NAMA_BULAN, byNewestTimestamp } from 'finkas/core/config';
  import { billingPeriod, createDuesLedger } from 'finkas/core/dues';
  import { deliverMutation, generateOperationId, generateTempId } from 'finkas/core/mutation';
  import {
    confirmAction,
    isNativeApp,
    nativeSaveBlob,
    writeClipboardText,
  } from 'finkas/core/native-bridge';
  import { isUnsyncedTempId } from 'finkas/core/offline';
  import { normalizePaymentAccount } from 'finkas/core/payment-account';
  import {
    addTransaction,
    getActiveGroupId,
    getGroupName,
    getState,
    notifyStateChange,
    saveCache,
  } from 'finkas/core/state';
  import {
    calculateMemberContribution,
    dateInputToIso,
    formatRp,
    getInitials,
    isoToDateInput,
    revealFileAction,
    showToast,
  } from 'finkas/core/utils';
  import {
    deleteAttachmentApi,
    downloadAttachmentBlob,
    formatFileSize,
    triggerBlobDownload,
    uploadAttachmentApi,
  } from '../../../src/svelte/handlers/attachments';
  import { appStore } from '../../../src/svelte/stores/app.svelte';
  import type { ArusTipe, Transaksi } from '../../../src/types/finkas';
  import { desktopStore } from '../lib/desktop-store.svelte';
  import { compressAttachmentImage } from '../lib/image-compress';
  import { openExternalSafe, printSingleReceipt } from '../lib/ledger-exports';

  let busy = $state(false);
  let attBusy = $state(false);

  // Current balance across active ledger
  let currentBalance = $derived.by(() =>
    appStore.transaksi.reduce((sum, t) => {
      const n = Number(t.Nominal) || 0;
      return sum + (t.Tipe_Arus === 'Masuk' ? n : -n);
    }, 0)
  );

  let currentAppState = $derived({
    anggota: appStore.anggota,
    kategori: appStore.kategori,
    transaksi: appStore.transaksi,
    skippedMonths: appStore.skippedMonths,
    kasStart: appStore.kasStart,
    paymentAccount: appStore.paymentAccount,
  });

  // ── Receipt state ───────────────────────────────────────────────
  let activeTrx = $derived.by<Transaksi | null>(() => {
    if (desktopStore.inspector.kind !== 'receipt' && desktopStore.inspector.kind !== 'edit-trx') {
      return null;
    }
    const id = desktopStore.inspector.trxId;
    return appStore.transaksi.find((t) => t.ID_Transaksi === id) ?? null;
  });

  let receiptMeta = $derived.by(() => {
    const trx = activeTrx;
    if (!trx) return null;
    const incoming = trx.Tipe_Arus === 'Masuk';
    const pending = isUnsyncedTempId(trx.ID_Transaksi);
    const d = new Date(trx.Timestamp);
    const dateLabel = Number.isFinite(d.valueOf())
      ? `${d.toLocaleString('id-ID', { timeZone: 'Asia/Jakarta', dateStyle: 'long', timeStyle: 'short' })} WIB`
      : '—';
    const categoryName = appStore.kategori.find((k) => k.ID_Kategori === trx.ID_Kategori)?.Nama_Kategori || '—';
    const memberName =
      trx.ID_Anggota && trx.ID_Anggota !== '-'
        ? appStore.anggota.find((a) => a.ID_Anggota === trx.ID_Anggota)?.Nama_Anggota || trx.ID_Anggota
        : null;
    const sealText = pending
      ? 'MENUNGGU SINKRON'
      : incoming
        ? 'TERVERIFIKASI · KAS SAH'
        : 'TERCATAT · ARSIP KAS';
    return { trx, incoming, pending, dateLabel, categoryName, memberName, sealText };
  });

  const onCopyReceipt = async () => {
    if (!receiptMeta) return;
    const { trx, dateLabel, categoryName, memberName, sealText } = receiptMeta;
    const group = getGroupName(getActiveGroupId()) || 'Finkas';
    const lines = [
      `${group} · ${trx.ID_Transaksi}`,
      `Waktu: ${dateLabel}`,
      `Arus: ${trx.Tipe_Arus} (${trx.Tipe_Arus === 'Masuk' ? '+' : '−'}${formatRp(trx.Nominal)})`,
      `Kategori: ${categoryName}`,
      ...(memberName ? [`Anggota: ${memberName}`] : []),
      ...(trx.Bulan_Iuran && trx.Bulan_Iuran !== '-' ? [`Periode: ${trx.Bulan_Iuran} ${trx.Tahun_Iuran}`] : []),
      `Keterangan: ${trx.Keterangan || '—'}`,
      sealText,
    ];
    try {
      await writeClipboardText(lines.join('\n'));
      showToast('Struk transaksi disalin.', 'success');
    } catch {
      showToast('Gagal menyalin struk.', 'error');
    }
  };

  const onDownloadAttachment = async () => {
    if (!activeTrx || !activeTrx.Bukti || attBusy) return;
    attBusy = true;
    try {
      const file = await downloadAttachmentBlob({ idTransaksi: activeTrx.ID_Transaksi });
      if (isNativeApp()) {
        const saved = await nativeSaveBlob(file.name, file.blob, file.type);
        if (saved.saved) {
          showToast('Bukti lampiran berhasil diunduh.', 'success', revealFileAction(saved.path));
        }
      } else {
        triggerBlobDownload(file.blob, file.name);
        showToast('Bukti lampiran diunduh.', 'success');
      }
    } catch (err) {
      showToast(err instanceof Error ? err.message : 'Gagal mengunduh bukti.', 'error');
    } finally {
      attBusy = false;
    }
  };

  const onUploadAttachment = async (e: Event) => {
    const input = e.currentTarget as HTMLInputElement;
    const rawFile = input.files?.[0];
    input.value = '';
    if (!rawFile || !activeTrx || attBusy) return;
    attBusy = true;
    try {
      const processed = await compressAttachmentImage(rawFile);
      const res = await uploadAttachmentApi({ idTransaksi: activeTrx.ID_Transaksi, file: processed });
      if (res.status) {
        notifyStateChange();
        saveCache();
        showToast('Bukti transaksi berhasil diunggah.', 'success');
      }
    } finally {
      attBusy = false;
    }
  };

  const onDeleteAttachment = async () => {
    if (!activeTrx || !activeTrx.Bukti || attBusy) return;
    const ok = await confirmAction('Hapus bukti lampiran transaksi ini?', 'Hapus Bukti');
    if (!ok) return;
    attBusy = true;
    try {
      const res = await deleteAttachmentApi({ idTransaksi: activeTrx.ID_Transaksi });
      if (res.status) {
        notifyStateChange();
        saveCache();
        showToast('Bukti lampiran dihapus.', 'success');
      }
    } finally {
      attBusy = false;
    }
  };

  const onDeleteTransaction = async () => {
    if (!activeTrx || busy) return;
    if (isUnsyncedTempId(activeTrx.ID_Transaksi)) {
      showToast('Transaksi belum tersimpan di server. Tunggu sinkronisasi selesai sebelum menghapus.', 'warning');
      return;
    }
    const ok = await confirmAction(
      `Hapus transaksi ${activeTrx.ID_Transaksi} (${formatRp(activeTrx.Nominal)})? Saldo kas akan disesuaikan.`,
      'Hapus Transaksi'
    );
    if (!ok) return;
    busy = true;
    const targetId = activeTrx.ID_Transaksi;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'hapusTransaksi',
        idTransaksi: targetId,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal menghapus transaksi.', 'error');
        return;
      }
      const core = getState();
      const idx = core.transaksi.findIndex((t) => t.ID_Transaksi === targetId);
      if (idx !== -1) core.transaksi.splice(idx, 1);
      notifyStateChange();
      saveCache();
      desktopStore.closeInspector();
      showToast(
        delivered ? `Transaksi ${targetId} dihapus.` : `Penghapusan ${targetId} dijadwalkan (offline).`,
        'success'
      );
      if (delivered) void desktopStore.loadActiveGroupData(true, false);
    } finally {
      busy = false;
    }
  };

  // ── Member Passbook & Inline QuickPay / Self-Pay state ──────────
  let memberYear = $state(desktopStore.selectedYear);
  let qpMonthIdx = $state<number | null>(null);
  let qpNominal = $state(DEFAULT_MONTHLY_FEE);
  let qpKategoriId = $state('');
  let qpNote = $state('');
  let selfPayMonths = $state<number[]>([]);

  let activeMember = $derived.by(() => {
    if (desktopStore.inspector.kind !== 'member') return null;
    const id = desktopStore.inspector.memberId;
    return appStore.anggota.find((a) => a.ID_Anggota === id) ?? null;
  });

  let memberLedger = $derived(createDuesLedger(currentAppState, { year: memberYear }));

  let memberMonths = $derived.by(() => {
    if (!activeMember) return [];
    return NAMA_BULAN.map((bulan, idx) => ({
      idx,
      bulan,
      short: bulan.slice(0, 3),
      info: memberLedger.getMonth(activeMember, idx, memberYear),
    }));
  });

  let memberSummary = $derived.by(() => {
    if (!activeMember) return null;
    const sum = memberLedger.summarize(activeMember);
    const totalContribution = calculateMemberContribution(appStore.transaksi, activeMember.ID_Anggota);
    return { ...sum, totalContribution };
  });

  let inflowCategories = $derived(appStore.kategori.filter((k) => k.Tipe === 'Masuk'));

  let lastMemberInitKey = '';
  let lastEditInitKey = '';
  let lastComposerInitKey = '';

  $effect(() => {
    const kind = desktopStore.inspector.kind;
    if (kind !== 'member') lastMemberInitKey = '';
    if (kind !== 'edit-trx') lastEditInitKey = '';
    if (kind !== 'composer') lastComposerInitKey = '';
  });

  // Reset member inspector controls when opening a different member or clicked month
  $effect(() => {
    const insp = desktopStore.inspector;
    if (insp.kind !== 'member') return;
    const initKey = `${insp.memberId}:${insp.quickPayMonthIdx ?? ''}:${insp.quickPayYear ?? ''}`;
    if (initKey === lastMemberInitKey) return;
    untrack(() => {
      const targetYear = insp.quickPayYear ?? desktopStore.selectedYear;
      memberYear = targetYear;
      const ang = appStore.anggota.find((a) => a.ID_Anggota === insp.memberId);
      if (!ang) return;
      lastMemberInitKey = initKey;
      const ledger = createDuesLedger(currentAppState, { year: targetYear });

      if (insp.quickPayMonthIdx !== undefined) {
        const m = ledger.getMonth(ang, insp.quickPayMonthIdx, targetYear);
        if (m.remaining > 0) {
          qpMonthIdx = insp.quickPayMonthIdx;
          qpNominal = m.remaining;
          selfPayMonths = [insp.quickPayMonthIdx];
        } else {
          qpMonthIdx = null;
          selfPayMonths = [];
        }
      } else {
        const firstUnpaid = NAMA_BULAN.findIndex((_, idx) => ledger.getMonth(ang, idx, targetYear).remaining > 0);
        qpMonthIdx = firstUnpaid >= 0 ? firstUnpaid : null;
        qpNominal = firstUnpaid >= 0 ? ledger.getMonth(ang, firstUnpaid, targetYear).remaining : DEFAULT_MONTHLY_FEE;
        selfPayMonths = NAMA_BULAN.map((_, idx) => idx).filter((idx) => {
          const m = ledger.getMonth(ang, idx, targetYear);
          return m.due && m.remaining > 0;
        });
      }
      qpKategoriId = inflowCategories[0]?.ID_Kategori || '';
      qpNote = '';
    });
  });

  let qpSelectedMonthInfo = $derived.by(() => {
    if (!activeMember || qpMonthIdx === null) return null;
    return memberMonths[qpMonthIdx] ?? null;
  });

  const onSelectMemberMonth = (idx: number) => {
    const m = memberMonths[idx];
    if (!m || !m.info.owed) return;
    if (m.info.status === 'paid') {
      const trx = appStore.transaksi
        .filter(
          (t) =>
            activeMember &&
            t.ID_Anggota === activeMember.ID_Anggota &&
            t.Tipe_Arus === 'Masuk' &&
            t.Bulan_Iuran === m.bulan &&
            Number(t.Tahun_Iuran) === memberYear &&
            Number(t.Nominal) > 0
        )
        .sort(byNewestTimestamp)[0];
      if (trx) desktopStore.openReceipt(trx.ID_Transaksi);
      return;
    }

    if (appStore.isAdminView) {
      qpMonthIdx = idx;
      qpNominal = m.info.remaining > 0 ? m.info.remaining : DEFAULT_MONTHLY_FEE;
    } else {
      if (selfPayMonths.includes(idx)) {
        selfPayMonths = selfPayMonths.filter((x) => x !== idx);
      } else {
        selfPayMonths = [...selfPayMonths, idx].sort((a, b) => a - b);
      }
    }
  };

  const onSubmitInlineQuickPay = async (e: SubmitEvent) => {
    e.preventDefault();
    if (!activeMember || !qpSelectedMonthInfo || busy) return;
    const nominal = Math.round(Number(qpNominal) || 0);
    if (nominal <= 0) {
      showToast('Nominal pembayaran harus lebih dari 0.', 'error');
      return;
    }
    const kategoriId = qpKategoriId || inflowCategories[0]?.ID_Kategori;
    if (!kategoriId) {
      showToast('Buat kategori pemasukan terlebih dahulu.', 'error');
      return;
    }
    const bulan = qpSelectedMonthInfo.bulan;
    const tahun = String(memberYear);
    const keterangan = qpNote.trim() || 'Iuran Anggota';
    const gid = getActiveGroupId();

    busy = true;
    try {
      const operationId = generateOperationId();
      const { delivered, result } = await deliverMutation({
        action: 'tambahTransaksi',
        operationId,
        dataForm: {
          tipeArus: 'Masuk',
          idKategori: kategoriId,
          idAnggota: activeMember.ID_Anggota,
          bulanIuran: bulan,
          tahunIuran: tahun,
          nominal,
          keterangan,
          operationId,
        },
      });

      if (delivered && !result.status) {
        showToast(result.message || 'Gagal mencatat pembayaran iuran.', 'error');
        return;
      }

      if (!delivered) {
        addTransaction({
          ID_Transaksi: generateTempId('TRX'),
          Timestamp: new Date().toISOString(),
          Tipe_Arus: 'Masuk',
          ID_Kategori: kategoriId,
          ID_Anggota: activeMember.ID_Anggota,
          Bulan_Iuran: bulan,
          Tahun_Iuran: tahun,
          Nominal: nominal,
          Keterangan: keterangan,
          groupId: gid,
          operationId,
        });
        saveCache();
        showToast(`Iuran ${bulan} ${tahun} disimpan di antrean offline.`, 'success');
      } else {
        const row = result.data?.transaction || (result.data?.ID_Transaksi ? (result.data as Transaksi) : null);
        if (row && row.ID_Transaksi) {
          addTransaction(row);
          saveCache();
        }
        showToast(`Iuran ${bulan} ${tahun} (${formatRp(nominal)}) berhasil dicatat.`, 'success');
        void desktopStore.loadActiveGroupData(true, false);
      }
      qpNote = '';
    } finally {
      busy = false;
    }
  };

  let paymentAccount = $derived(normalizePaymentAccount(appStore.paymentAccount));

  let selfPayDraft = $derived.by(() => {
    if (!activeMember) return { total: 0, text: '', waUrl: '' };
    const chosen = selfPayMonths
      .map((idx) => memberMonths[idx])
      .filter((m): m is NonNullable<typeof m> => Boolean(m && m.info.remaining > 0));
    const total = chosen.reduce((s, m) => s + m.info.remaining, 0);
    if (total === 0) return { total: 0, text: '', waUrl: '' };
    const group = getGroupName(getActiveGroupId()) || 'Finkas';
    const transfer =
      paymentAccount.bank && paymentAccount.number
        ? `${paymentAccount.bank} · ${paymentAccount.number}${paymentAccount.holder ? ` · a.n. ${paymentAccount.holder}` : ''}`
        : '';
    const text = [
      `Konfirmasi pembayaran iuran — ${group}`,
      `Nama: ${activeMember.Nama_Anggota}`,
      ...chosen.map((m) => `• ${m.bulan} ${memberYear}: ${formatRp(m.info.remaining)}`),
      `Total transfer: ${formatRp(total)}`,
      ...(transfer ? [`Rekening kas: ${transfer}`] : []),
      'Mohon periksa transfer dan catat pembayaran saya. Terima kasih.',
    ].join('\n');
    const waUrl = `https://wa.me/${paymentAccount.whatsapp}?text=${encodeURIComponent(text)}`;
    return { total, text, waUrl };
  });

  // ── Edit Transaction state ──────────────────────────────────────
  let editFlow = $state<ArusTipe>('Masuk');
  let editNominal = $state(0);
  let editKategori = $state('');
  let editAnggota = $state('-');
  let editBulan = $state('-');
  let editTahun = $state('');
  let editTanggal = $state('');
  let editKeterangan = $state('');

  $effect(() => {
    const insp = desktopStore.inspector;
    if (insp.kind !== 'edit-trx') return;
    const initKey = insp.trxId;
    if (initKey === lastEditInitKey) return;
    untrack(() => {
      const trx = activeTrx;
      if (!trx) return;
      lastEditInitKey = initKey;
      editFlow = trx.Tipe_Arus;
      editNominal = Number(trx.Nominal) || 0;
      editKategori = trx.ID_Kategori || '';
      editAnggota = trx.ID_Anggota || '-';
      editBulan = trx.Bulan_Iuran || '-';
      editTahun = trx.Tahun_Iuran && trx.Tahun_Iuran !== '-' ? String(trx.Tahun_Iuran) : '';
      editTanggal = isoToDateInput(trx.Timestamp);
      editKeterangan = trx.Keterangan || '';
    });
  });

  let editCategories = $derived(appStore.kategori.filter((k) => k.Tipe === editFlow));

  $effect(() => {
    if (desktopStore.inspector.kind !== 'edit-trx') return;
    if (editCategories.length > 0 && !editCategories.some((k) => k.ID_Kategori === editKategori)) {
      editKategori = editCategories[0].ID_Kategori;
    }
  });

  let editDelta = $derived.by(() => {
    if (!activeTrx) return { oldSigned: 0, newSigned: 0, delta: 0, nextBalance: currentBalance };
    const oldSigned = activeTrx.Tipe_Arus === 'Masuk' ? Number(activeTrx.Nominal) || 0 : -(Number(activeTrx.Nominal) || 0);
    const cleanNew = Math.max(0, Math.round(Number(editNominal) || 0));
    const newSigned = editFlow === 'Masuk' ? cleanNew : -cleanNew;
    const delta = newSigned - oldSigned;
    return { oldSigned, newSigned, delta, nextBalance: currentBalance + delta };
  });

  const onSubmitEditTrx = async (e: SubmitEvent) => {
    e.preventDefault();
    if (!activeTrx || busy) return;
    if (isUnsyncedTempId(activeTrx.ID_Transaksi)) {
      showToast('Transaksi belum tersimpan ke server. Tunggu sinkronisasi selesai.', 'warning');
      return;
    }
    const nominal = Math.round(Number(editNominal) || 0);
    if (nominal <= 0) {
      showToast('Nominal harus lebih dari 0.', 'error');
      return;
    }
    if (!editKategori) {
      showToast('Pilih kategori terlebih dahulu.', 'error');
      return;
    }
    const idTransaksi = activeTrx.ID_Transaksi;
    const dataForm = {
      idTransaksi,
      tipeArus: editFlow,
      idKategori: editKategori,
      idAnggota: editAnggota || '-',
      bulanIuran: editBulan || '-',
      tahunIuran: editTahun.trim() || '-',
      nominal,
      keterangan: editKeterangan.trim(),
      timestamp: dateInputToIso(editTanggal) || undefined,
    };

    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'editTransaksi',
        idTransaksi,
        dataForm,
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal memperbarui transaksi.', 'error');
        return;
      }
      const nextId =
        (delivered && (result.data as { idTransaksi?: string } | undefined)?.idTransaksi) || idTransaksi;
      const core = getState();
      const target = core.transaksi.find((t) => t.ID_Transaksi === idTransaksi);
      if (target) {
        target.ID_Transaksi = nextId;
        target.Tipe_Arus = editFlow;
        target.ID_Kategori = editKategori;
        target.ID_Anggota = dataForm.idAnggota;
        target.Bulan_Iuran = dataForm.bulanIuran;
        target.Tahun_Iuran = dataForm.tahunIuran;
        target.Nominal = nominal;
        target.Keterangan = dataForm.keterangan;
        if (dataForm.timestamp) target.Timestamp = dataForm.timestamp;
      }
      notifyStateChange();
      saveCache();
      showToast(
        delivered ? `Transaksi ${nextId} berhasil diperbarui.` : `Koreksi ${nextId} disimpan di antrean offline.`,
        'success'
      );
      desktopStore.openReceipt(nextId);
      if (delivered) void desktopStore.loadActiveGroupData(true, false);
    } finally {
      busy = false;
    }
  };

  // ── Quick Composer state (for + Catat Transaksi / Ctrl+N) ───────
  const MAX_BULK_TRANSACTIONS = 300;
  let compTab = $state<'iuran' | 'operasional'>('iuran');
  let compFlow = $state<ArusTipe>('Keluar');
  let compKategori = $state('');
  let compAnggota = $state('');
  let compSelectedMemberIds = $state<string[]>([]);
  let compMemberSearch = $state('');
  let compBulan = $state(NAMA_BULAN[billingPeriod().monthIndex]);
  let compTahun = $state(String(billingPeriod().year));
  let compNominal = $state(DEFAULT_MONTHLY_FEE);
  let compTanggal = $state('');
  let compKeterangan = $state('');

  $effect(() => {
    const insp = desktopStore.inspector;
    if (insp.kind !== 'composer') return;
    const initKey = insp.tab;
    if (initKey === lastComposerInitKey) return;
    lastComposerInitKey = initKey;
    untrack(() => {
      compTab = insp.tab;
      compFlow = compTab === 'iuran' ? 'Masuk' : 'Keluar';
      const cats = appStore.kategori.filter((k) => k.Tipe === compFlow);
      compKategori = cats[0]?.ID_Kategori || '';
      compAnggota = '-';
      compSelectedMemberIds = [];
      compMemberSearch = '';
      compNominal = compTab === 'iuran' ? DEFAULT_MONTHLY_FEE : 0;
      compBulan = NAMA_BULAN[billingPeriod().monthIndex];
      compTahun = String(desktopStore.selectedYear);
      compTanggal = '';
      compKeterangan = '';
    });
  });

  let compCategories = $derived(
    appStore.kategori.filter((k) => k.Tipe === (compTab === 'iuran' ? 'Masuk' : compFlow))
  );

  let compAllBulkRows = $derived.by(() => {
    if (compTab !== 'iuran') return [];
    const monthIndex = NAMA_BULAN.indexOf(compBulan);
    const yearNum = /^\d{4}$/.test(compTahun.trim()) ? Number(compTahun.trim()) : desktopStore.selectedYear;
    const ledger = createDuesLedger(currentAppState, { year: yearNum });
    return appStore.anggota
      .filter((a) => a.Status_Aktif === 'Aktif')
      .sort((a, b) => a.Nama_Anggota.localeCompare(b.Nama_Anggota))
      .map((ang) => {
        const m = monthIndex >= 0 ? ledger.getMonth(ang, monthIndex, yearNum) : null;
        const disabled = Boolean(m && (!m.owed || m.status === 'paid'));
        const badge = !m ? '—' : !m.owed ? 'Libur' : m.status === 'paid' ? 'Lunas' : m.status === 'partial' ? 'Sebagian' : 'Belum';
        const tone = !m || !m.owed ? 'chip' : m.status === 'paid' ? 'chip paid' : 'chip warn';
        return { ang, disabled, badge, tone };
      });
  });

  let compBulkRows = $derived.by(() => {
    const q = compMemberSearch.trim().toLowerCase();
    if (!q) return compAllBulkRows;
    return compAllBulkRows.filter(
      (row) => row.ang.Nama_Anggota.toLowerCase().includes(q) || row.ang.ID_Anggota.toLowerCase().includes(q)
    );
  });

  let compEligibleIds = $derived(
    compAllBulkRows.filter((row) => !row.disabled).map((row) => row.ang.ID_Anggota)
  );

  let compSelectedValidIds = $derived(
    compSelectedMemberIds.filter((id) => compEligibleIds.includes(id))
  );

  let compBulkTotal = $derived(compSelectedValidIds.length * Math.max(0, Math.round(Number(compNominal) || 0)));

  const toggleBulkMember = (id: string, checked: boolean) => {
    if (checked) {
      if (!compSelectedMemberIds.includes(id)) {
        compSelectedMemberIds = [...compSelectedMemberIds, id];
      }
    } else {
      compSelectedMemberIds = compSelectedMemberIds.filter((item) => item !== id);
    }
  };

  const selectAllUnpaidBulk = () => {
    compSelectedMemberIds = compEligibleIds.slice(0, MAX_BULK_TRANSACTIONS);
  };

  const clearBulkSelection = () => {
    compSelectedMemberIds = [];
  };

  $effect(() => {
    if (desktopStore.inspector.kind !== 'composer') return;
    if (compCategories.length > 0 && !compCategories.some((k) => k.ID_Kategori === compKategori)) {
      compKategori = compCategories[0].ID_Kategori;
    }
  });

  const onSubmitComposer = async (e: SubmitEvent) => {
    e.preventDefault();
    if (busy) return;
    const nominal = Math.round(Number(compNominal) || 0);
    if (nominal <= 0) {
      showToast('Nominal harus lebih dari 0.', 'error');
      return;
    }
    if (!compKategori) {
      showToast('Pilih kategori transaksi terlebih dahulu.', 'error');
      return;
    }
    const isIuran = compTab === 'iuran';
    const timestamp = dateInputToIso(compTanggal) || undefined;
    const keterangan = compKeterangan.trim() || (isIuran ? 'Iuran Anggota' : 'Operasional Kas');
    const operationId = generateOperationId();
    const gid = getActiveGroupId();

    if (isIuran) {
      const arrIdAnggota = compSelectedValidIds;
      if (arrIdAnggota.length === 0) {
        showToast('Pilih minimal 1 anggota yang belum lunas.', 'warning');
        return;
      }
      if (arrIdAnggota.length > MAX_BULK_TRANSACTIONS) {
        showToast(`Maksimal ${MAX_BULK_TRANSACTIONS} anggota per simpan massal.`, 'warning');
        return;
      }
      if (!/^\d{4}$/.test(compTahun.trim())) {
        showToast('Tahun iuran harus 4 digit angka.', 'warning');
        return;
      }

      busy = true;
      try {
        const isBulk = arrIdAnggota.length > 1;
        const { delivered, result } = await deliverMutation(
          isBulk
            ? {
                action: 'tambahTransaksiMassal',
                operationId,
                dataForm: {
                  tipeArus: 'Masuk',
                  idKategori: compKategori,
                  arrIdAnggota,
                  bulanIuran: compBulan,
                  tahunIuran: compTahun.trim(),
                  nominal,
                  keterangan,
                  timestamp,
                  operationId,
                },
              }
            : {
                action: 'tambahTransaksi',
                operationId,
                dataForm: {
                  tipeArus: 'Masuk',
                  idKategori: compKategori,
                  idAnggota: arrIdAnggota[0],
                  bulanIuran: compBulan,
                  tahunIuran: compTahun.trim(),
                  nominal,
                  keterangan,
                  timestamp,
                  operationId,
                },
              }
        );

        if (delivered && !result.status) {
          showToast(result.message || 'Gagal menyimpan pembayaran iuran.', 'error');
          return;
        }

        if (!delivered) {
          for (const idAnggota of arrIdAnggota) {
            addTransaction({
              ID_Transaksi: generateTempId('TRX'),
              Timestamp: timestamp || new Date().toISOString(),
              Tipe_Arus: 'Masuk',
              ID_Kategori: compKategori,
              ID_Anggota: idAnggota,
              Bulan_Iuran: compBulan,
              Tahun_Iuran: compTahun.trim(),
              Nominal: nominal,
              Keterangan: keterangan,
              groupId: gid,
              operationId,
            });
          }
          saveCache();
          compSelectedMemberIds = [];
          showToast(`${arrIdAnggota.length} iuran disimpan ke antrean offline.`, 'info');
        } else {
          if (isBulk) {
            const bulkData = result.data as { rows?: Transaksi[]; transactions?: Transaksi[] } | undefined;
            const rows = bulkData?.rows ?? bulkData?.transactions;
            if (Array.isArray(rows) && rows.length > 0) {
              for (const row of rows) addTransaction(row);
              saveCache();
            }
            compSelectedMemberIds = [];
            showToast(`${arrIdAnggota.length} iuran (${formatRp(arrIdAnggota.length * nominal)}) berhasil dicatat.`, 'success');
          } else {
            const row = result.data?.transaction || (result.data?.ID_Transaksi ? (result.data as Transaksi) : null);
            if (row && row.ID_Transaksi) {
              addTransaction(row);
              saveCache();
              desktopStore.openReceipt(row.ID_Transaksi);
            }
            compSelectedMemberIds = [];
            showToast(`Iuran (${formatRp(nominal)}) berhasil dicatat.`, 'success');
          }
          void desktopStore.loadActiveGroupData(true, false);
        }
      } finally {
        busy = false;
      }
      return;
    }

    const tipeArus: ArusTipe = compFlow;
    busy = true;
    try {
      const { delivered, result } = await deliverMutation({
        action: 'tambahTransaksi',
        operationId,
        dataForm: {
          tipeArus,
          idKategori: compKategori,
          idAnggota: compAnggota || '-',
          bulanIuran: '-',
          tahunIuran: '-',
          nominal,
          keterangan,
          timestamp,
          operationId,
        },
      });
      if (delivered && !result.status) {
        showToast(result.message || 'Gagal menyimpan transaksi.', 'error');
        return;
      }
      if (!delivered) {
        addTransaction({
          ID_Transaksi: generateTempId('TRX'),
          Timestamp: timestamp || new Date().toISOString(),
          Tipe_Arus: tipeArus,
          ID_Kategori: compKategori,
          ID_Anggota: compAnggota || '-',
          Bulan_Iuran: '-',
          Tahun_Iuran: '-',
          Nominal: nominal,
          Keterangan: keterangan,
          groupId: gid,
          operationId,
        });
        saveCache();
        showToast('Transaksi disimpan ke antrean offline.', 'success');
      } else {
        const row = result.data?.transaction || (result.data?.ID_Transaksi ? (result.data as Transaksi) : null);
        if (row && row.ID_Transaksi) {
          addTransaction(row);
          saveCache();
          desktopStore.openReceipt(row.ID_Transaksi);
        }
        showToast(`Transaksi ${tipeArus} (${formatRp(nominal)}) berhasil dicatat.`, 'success');
        void desktopStore.loadActiveGroupData(true, false);
      }
    } finally {
      busy = false;
    }
  };
</script>

{#if desktopStore.inspector.kind !== 'none'}
  <aside class="desk-inspector" aria-label="Panel Inspektor">
    <div class="insp-header">
      <div>
        <div class="insp-title">
          {#if desktopStore.inspector.kind === 'receipt'}
            Struk Digital
          {:else if desktopStore.inspector.kind === 'member'}
            Buku Iuran Anggota
          {:else if desktopStore.inspector.kind === 'edit-trx'}
            Koreksi Transaksi
          {:else}
            Catat Transaksi
          {/if}
        </div>
        <div class="insp-sub">
          {#if desktopStore.inspector.kind === 'receipt' && activeTrx}
            <span class="tabular">{activeTrx.ID_Transaksi}</span>
          {:else if desktopStore.inspector.kind === 'member' && activeMember}
            {activeMember.Nama_Anggota}
          {:else if desktopStore.inspector.kind === 'edit-trx' && activeTrx}
            <span class="tabular">{activeTrx.ID_Transaksi}</span>
          {:else}
            Pencatatan cepat kas grup
          {/if}
        </div>
      </div>
      <button type="button" class="icon-btn" onclick={() => desktopStore.closeInspector()} aria-label="Tutup Panel">
        <i class="ph ph-x" aria-hidden="true"></i>
      </button>
    </div>

    <div class="insp-body">
      <!-- ── RECEIPT MODE ─────────────────────────────────────────── -->
      {#if desktopStore.inspector.kind === 'receipt'}
        {#if receiptMeta}
          <div class="receipt-seal-banner" class:pending={receiptMeta.pending}>
            <span>
              <i class={receiptMeta.pending ? 'ph ph-clock' : 'ph-fill ph-seal-check'} aria-hidden="true"></i>
              {receiptMeta.sealText}
            </span>
            <span>{receiptMeta.trx.Tipe_Arus}</span>
          </div>

          <div class="desk-card" style="display: flex; flex-direction: column; gap: 12px;">
            <div
              class={`receipt-amount-lg money-sensitive ${receiptMeta.incoming ? 'amt-inflow' : 'amt-outflow'}`}
            >
              {receiptMeta.incoming ? '+' : '−'}{formatRp(receiptMeta.trx.Nominal)}
            </div>

            <dl class="kv-list">
              <dt>Waktu (WIB)</dt>
              <dd class="tabular">{receiptMeta.dateLabel}</dd>
              <dt>Kategori</dt>
              <dd>{receiptMeta.categoryName}</dd>
              {#if receiptMeta.memberName}
                <dt>Anggota</dt>
                <dd>{receiptMeta.memberName}</dd>
              {/if}
              {#if receiptMeta.trx.Bulan_Iuran && receiptMeta.trx.Bulan_Iuran !== '-'}
                <dt>Periode</dt>
                <dd class="tabular">{receiptMeta.trx.Bulan_Iuran} {receiptMeta.trx.Tahun_Iuran}</dd>
              {/if}
              <dt>Keterangan</dt>
              <dd>{receiptMeta.trx.Keterangan || '—'}</dd>
              <dt>No. Referensi</dt>
              <dd class="tabular">{receiptMeta.trx.ID_Transaksi}</dd>
            </dl>
          </div>

          <div class="insp-section">
            <span class="insp-section-title">Bukti Lampiran</span>
            {#if receiptMeta.trx.Bukti && !receiptMeta.pending}
              <div style="display: flex; align-items: center; justify-content: space-between; gap: 8px; font-size: 12.5px;">
                <div style="min-width: 0;">
                  <div style="font-weight: 700; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;">
                    {receiptMeta.trx.Bukti.name}
                  </div>
                  <div class="tabular" style="font-size: 11px; color: var(--text-muted);">
                    {formatFileSize(receiptMeta.trx.Bukti.size)} · {receiptMeta.trx.Bukti.type}
                  </div>
                </div>
                <div style="display: flex; gap: 6px; flex-shrink: 0;">
                  <button type="button" class="btn btn-sm" disabled={attBusy} onclick={onDownloadAttachment}>
                    <i class="ph ph-download-simple" aria-hidden="true"></i>
                    <span>Unduh</span>
                  </button>
                  {#if appStore.isAdminView}
                    <button type="button" class="btn btn-sm btn-danger" disabled={attBusy} onclick={onDeleteAttachment} aria-label="Hapus Bukti">
                      <i class="ph ph-trash" aria-hidden="true"></i>
                    </button>
                  {/if}
                </div>
              </div>
            {:else}
              <p style="font-size: 12px; color: var(--text-muted);">
                {receiptMeta.pending
                  ? 'Sinkronkan transaksi terlebih dahulu untuk melampirkan bukti.'
                  : 'Belum ada bukti gambar/PDF terlampir.'}
              </p>
            {/if}

            {#if appStore.isAdminView && !receiptMeta.pending}
              <label class="btn btn-sm" style="width: fit-content; cursor: pointer;">
                <i class={attBusy ? 'ph ph-spinner-gap ph-spin' : 'ph ph-upload-simple'} aria-hidden="true"></i>
                <span>{receiptMeta.trx.Bukti ? 'Ganti Bukti (Auto-Kompres ≤512 KB)' : 'Unggah Bukti (JPG/PNG/WebP/PDF)'}</span>
                <input
                  type="file"
                  accept=".jpg,.jpeg,.png,.webp,.pdf,image/jpeg,image/png,image/webp,application/pdf"
                  disabled={attBusy}
                  onchange={onUploadAttachment}
                  style="display: none;"
                />
              </label>
            {/if}
          </div>

          <div style="display: flex; flex-wrap: wrap; gap: 8px;">
            <button type="button" class="btn btn-sm" style="flex: 1;" onclick={onCopyReceipt}>
              <i class="ph ph-copy" aria-hidden="true"></i>
              <span>Salin Struk</span>
            </button>
            <button type="button" class="btn btn-sm" style="flex: 1;" onclick={() => printSingleReceipt(receiptMeta.trx)}>
              <i class="ph ph-printer" aria-hidden="true"></i>
              <span>Cetak Struk</span>
            </button>
          </div>

          {#if appStore.isAdminView}
            <div style="display: flex; gap: 8px; padding-top: 4px; border-top: 1px solid var(--border);">
              <button
                type="button"
                class="btn btn-sm"
                style="flex: 1;"
                disabled={receiptMeta.pending}
                onclick={() => desktopStore.openEditTransaction(receiptMeta.trx.ID_Transaksi)}
              >
                <i class="ph ph-pencil-simple" aria-hidden="true"></i>
                <span>Edit Transaksi</span>
              </button>
              <button
                type="button"
                class="btn btn-sm btn-danger"
                style="flex: 1;"
                disabled={busy || receiptMeta.pending}
                onclick={onDeleteTransaction}
              >
                <i class="ph ph-trash" aria-hidden="true"></i>
                <span>Hapus Transaksi</span>
              </button>
            </div>
          {/if}
        {:else}
          <p style="font-size: 13px; color: var(--text-muted);">Transaksi tidak ditemukan di buku kas aktif.</p>
        {/if}

      <!-- ── MEMBER PASSBOOK & INLINE QUICKPAY / SELF-PAY MODE ────── -->
      {:else if desktopStore.inspector.kind === 'member'}
        {#if activeMember && memberSummary}
          <div class="desk-card" style="display: flex; flex-direction: column; gap: 10px;">
            <div style="display: flex; align-items: center; gap: 12px;">
              <div
                style="width: 40px; height: 40px; border-radius: 12px; background: var(--accent-tint); border: 1px solid var(--accent-border); color: var(--accent); font-weight: 800; display: inline-flex; align-items: center; justify-content: center; flex-shrink: 0;"
              >
                {getInitials(activeMember.Nama_Anggota)}
              </div>
              <div style="min-width: 0; flex: 1;">
                <div style="font-weight: 800; font-size: 14.5px;">{activeMember.Nama_Anggota}</div>
                <div class="tabular" style="font-size: 11.5px; color: var(--text-muted);">
                  {activeMember.ID_Anggota} · Total Kontribusi: <span class="money-sensitive">{formatRp(memberSummary.totalContribution)}</span>
                </div>
              </div>
              {#if activeMember.Nomor_WA}
                <button
                  type="button"
                  class="icon-btn"
                  title={`Hubungi WA ${activeMember.Nomor_WA}`}
                  onclick={() => openExternalSafe(`https://wa.me/${activeMember.Nomor_WA?.replace(/\D/g, '').replace(/^0/, '62')}`)}
                >
                  <i class="ph ph-whatsapp-logo" aria-hidden="true"></i>
                </button>
              {/if}
            </div>

            <div style="display: flex; align-items: center; gap: 8px; flex-wrap: wrap;">
              <span class="chip paid tabular">
                {memberSummary.months.length - memberSummary.unpaidMonths}/{memberSummary.months.length} Lunas ({memberYear})
              </span>
              {#if memberSummary.arrears > 0}
                <span class="chip warn tabular money-sensitive">
                  Tunggakan: {formatRp(memberSummary.arrears)}
                </span>
              {:else}
                <span class="chip paid">Tertib Iuran</span>
              {/if}
            </div>
          </div>

          <div class="insp-section">
            <div style="display: flex; align-items: center; justify-content: space-between;">
              <span class="insp-section-title">Status 12 Bulan ({memberYear})</span>
              <div style="display: flex; gap: 4px;">
                <button type="button" class="btn btn-sm" onclick={() => { memberYear -= 1; }} aria-label="Tahun Sebelumnya">‹</button>
                <button type="button" class="btn btn-sm" onclick={() => { memberYear += 1; }} aria-label="Tahun Berikutnya">›</button>
              </div>
            </div>

            <div class="month-mini-grid">
              {#each memberMonths as m (m.idx)}
                {@const isSelected = appStore.isAdminView ? qpMonthIdx === m.idx : selfPayMonths.includes(m.idx)}
                <button
                  type="button"
                  class="month-mini-btn"
                  class:paid={m.info.status === 'paid'}
                  class:partial={m.info.status === 'partial'}
                  class:unpaid={m.info.status === 'unpaid' && m.info.due}
                  class:selected={isSelected}
                  disabled={!m.info.owed}
                  onclick={() => onSelectMemberMonth(m.idx)}
                  title={`${m.bulan} ${memberYear}: ${m.info.status}`}
                >
                  <span>{m.short}</span>
                  <span style="font-size: 9.5px; opacity: 0.85;">
                    {#if !m.info.owed}
                      Libur
                    {:else if m.info.status === 'paid'}
                      Lunas
                    {:else if m.info.status === 'partial'}
                      Sebagian
                    {:else if m.info.due}
                      Belum
                    {:else}
                      Nanti
                    {/if}
                  </span>
                </button>
              {/each}
            </div>
          </div>

          {#if appStore.isAdminView}
            {#if qpSelectedMonthInfo && qpSelectedMonthInfo.info.remaining > 0}
              <form class="insp-section" onsubmit={onSubmitInlineQuickPay}>
                <div style="display: flex; align-items: center; justify-content: space-between;">
                  <span class="insp-section-title">
                    QuickPay · {qpSelectedMonthInfo.bulan} {memberYear}
                  </span>
                  <span class="chip warn tabular">Sisa {formatRp(qpSelectedMonthInfo.info.remaining)}</span>
                </div>

                <div style="display: flex; gap: 6px;">
                  <button
                    type="button"
                    class="btn btn-sm"
                    style="flex: 1;"
                    onclick={() => { qpNominal = qpSelectedMonthInfo.info.remaining; }}
                  >
                    Lunasi ({formatRp(qpSelectedMonthInfo.info.remaining)})
                  </button>
                  {#if qpSelectedMonthInfo.info.remaining >= 2000}
                    <button
                      type="button"
                      class="btn btn-sm"
                      onclick={() => { qpNominal = Math.round(qpSelectedMonthInfo.info.remaining / 2); }}
                    >
                      50%
                    </button>
                  {/if}
                </div>

                <div class="form-field">
                  <label for="qp-inline-nominal">Nominal Setoran (Rp)</label>
                  <input
                    id="qp-inline-nominal"
                    type="number"
                    min="1"
                    step="1000"
                    class="desk-input tabular"
                    bind:value={qpNominal}
                    required
                  />
                </div>

                <div class="form-field">
                  <label for="qp-inline-kat">Kategori Pemasukan</label>
                  <select id="qp-inline-kat" class="desk-select" bind:value={qpKategoriId} required>
                    {#each inflowCategories as kat (kat.ID_Kategori)}
                      <option value={kat.ID_Kategori}>{kat.Nama_Kategori}</option>
                    {/each}
                  </select>
                </div>

                <div class="form-field">
                  <label for="qp-inline-note">Catatan (Opsional)</label>
                  <input
                    id="qp-inline-note"
                    type="text"
                    class="desk-input"
                    bind:value={qpNote}
                    placeholder="Contoh: Transfer BCA"
                  />
                </div>

                <div style="font-size: 11.5px; color: var(--text-muted);" class="tabular money-sensitive">
                  Saldo: {formatRp(currentBalance)} → <strong>{formatRp(currentBalance + Math.max(0, Number(qpNominal) || 0))}</strong>
                </div>

                <button type="submit" class="btn btn-primary" disabled={busy}>
                  {busy ? 'Menyimpan…' : `Simpan Setoran ${qpSelectedMonthInfo.short}`}
                </button>
              </form>
            {:else}
              <div class="insp-section">
                <span class="insp-section-title">QuickPay Inline</span>
                <p style="font-size: 12.5px; color: var(--text-muted);">
                  Klik bulan yang berstatus <strong>Belum</strong>, <strong>Sebagian</strong>, atau <strong>Nanti</strong> pada grid di atas untuk langsung mencatat pembayaran.
                </p>
              </div>
            {/if}
          {:else}
            <!-- Member View: Self-Pay WA Preview -->
            <div class="insp-section">
              <span class="insp-section-title">Konfirmasi Transfer (Self-Pay)</span>

              <div class="desk-card" style="padding: 11px 12px; display: flex; flex-direction: column; gap: 4px;">
                {#if paymentAccount.bank && paymentAccount.number}
                  <div style="font-size: 11.5px; color: var(--text-muted); font-weight: 700;">{paymentAccount.bank}</div>
                  <div style="display: flex; align-items: center; justify-content: space-between; gap: 8px;">
                    <span class="tabular" style="font-size: 15px; font-weight: 800;">{paymentAccount.number}</span>
                    <button
                      type="button"
                      class="btn btn-sm"
                      onclick={async () => {
                        await writeClipboardText(paymentAccount.number);
                        showToast('Nomor rekening disalin.', 'success');
                      }}
                    >
                      Salin
                    </button>
                  </div>
                  {#if paymentAccount.holder}
                    <div style="font-size: 12px; color: var(--text-muted);">a.n. {paymentAccount.holder}</div>
                  {/if}
                {:else}
                  <div style="font-size: 12px; color: var(--text-muted);">Rekening kas belum diatur pengurus.</div>
                {/if}
              </div>

              <div style="display: flex; align-items: center; justify-content: space-between;">
                <span style="font-size: 12px; color: var(--text-muted);">Total Terpilih ({selfPayMonths.length} bln)</span>
                <span class="amt-inflow money-sensitive">{formatRp(selfPayDraft.total)}</span>
              </div>

              {#if selfPayDraft.text}
                <textarea
                  class="desk-input"
                  readonly
                  rows="5"
                  style="height: auto; padding: 8px 10px; font-size: 12px; resize: vertical;"
                  value={selfPayDraft.text}
                ></textarea>
                <div style="display: flex; gap: 8px;">
                  <button
                    type="button"
                    class="btn btn-sm"
                    style="flex: 1;"
                    onclick={async () => {
                      await writeClipboardText(selfPayDraft.text);
                      showToast('Draf konfirmasi WA disalin.', 'success');
                    }}
                  >
                    <i class="ph ph-copy" aria-hidden="true"></i>
                    <span>Salin Draf</span>
                  </button>
                  <button
                    type="button"
                    class="btn btn-sm btn-primary"
                    style="flex: 1;"
                    onclick={() => openExternalSafe(selfPayDraft.waUrl)}
                  >
                    <i class="ph ph-whatsapp-logo" aria-hidden="true"></i>
                    <span>Kirim WA</span>
                  </button>
                </div>
              {:else}
                <p style="font-size: 12px; color: var(--text-muted);">
                  Pilih minimal 1 bulan belum lunas pada grid di atas untuk menyiapkan konfirmasi transfer.
                </p>
              {/if}
            </div>
          {/if}
        {:else}
          <p style="font-size: 13px; color: var(--text-muted);">Anggota tidak ditemukan.</p>
        {/if}

      <!-- ── EDIT TRANSACTION MODE ────────────────────────────────── -->
      {:else if desktopStore.inspector.kind === 'edit-trx'}
        {#if activeTrx}
          <form class="insp-section" onsubmit={onSubmitEditTrx}>
            <div class="form-field">
              <label for="edit-desk-flow">Tipe Arus Kas</label>
              <select id="edit-desk-flow" class="desk-select" bind:value={editFlow}>
                <option value="Masuk">Masuk (+)</option>
                <option value="Keluar">Keluar (−)</option>
              </select>
            </div>

            <div class="form-field">
              <label for="edit-desk-nominal">Nominal (Rp)</label>
              <input
                id="edit-desk-nominal"
                type="number"
                min="1"
                step="1"
                class="desk-input tabular"
                bind:value={editNominal}
                required
              />
            </div>

            <div class="desk-card" style="padding: 10px 12px; display: flex; flex-direction: column; gap: 4px;">
              <div style="font-size: 11px; color: var(--text-muted); font-weight: 700;">PRATINJAU DELTA SALDO</div>
              <div class="tabular money-sensitive" style="font-size: 12.5px;">
                {formatRp(currentBalance)} → <strong>{formatRp(editDelta.nextBalance)}</strong>
              </div>
              <div class={editDelta.delta >= 0 ? 'amt-inflow' : 'amt-outflow'} style="font-size: 12px;">
                Selisih: {editDelta.delta >= 0 ? '+' : '−'}{formatRp(Math.abs(editDelta.delta))}
              </div>
            </div>

            <div class="form-field">
              <label for="edit-desk-kat">Kategori</label>
              <select id="edit-desk-kat" class="desk-select" bind:value={editKategori} required>
                {#each editCategories as kat (kat.ID_Kategori)}
                  <option value={kat.ID_Kategori}>{kat.Nama_Kategori}</option>
                {/each}
              </select>
            </div>

            <div class="form-field">
              <label for="edit-desk-ang">Anggota</label>
              <select id="edit-desk-ang" class="desk-select" bind:value={editAnggota}>
                <option value="-">— (Operasional / Umum)</option>
                {#each appStore.anggota as ang (ang.ID_Anggota)}
                  <option value={ang.ID_Anggota}>{ang.Nama_Anggota}</option>
                {/each}
              </select>
            </div>

            <div style="display: grid; grid-template-columns: 1fr 90px; gap: 8px;">
              <div class="form-field">
                <label for="edit-desk-bulan">Bulan Iuran</label>
                <select id="edit-desk-bulan" class="desk-select" bind:value={editBulan}>
                  <option value="-">—</option>
                  {#each NAMA_BULAN as b (b)}
                    <option value={b}>{b}</option>
                  {/each}
                </select>
              </div>
              <div class="form-field">
                <label for="edit-desk-tahun">Tahun</label>
                <input id="edit-desk-tahun" type="text" class="desk-input tabular" bind:value={editTahun} placeholder="2026" />
              </div>
            </div>

            <div class="form-field">
              <label for="edit-desk-tgl">Tanggal Transaksi</label>
              <input id="edit-desk-tgl" type="date" class="desk-input tabular" bind:value={editTanggal} />
            </div>

            <div class="form-field">
              <label for="edit-desk-ket">Keterangan</label>
              <input id="edit-desk-ket" type="text" class="desk-input" bind:value={editKeterangan} placeholder="Catatan transaksi" />
            </div>

            <div style="display: flex; gap: 8px; padding-top: 4px;">
              <button
                type="button"
                class="btn"
                style="flex: 1;"
                onclick={() => desktopStore.openReceipt(activeTrx.ID_Transaksi)}
              >
                Batal
              </button>
              <button type="submit" class="btn btn-primary" style="flex: 1;" disabled={busy}>
                {busy ? 'Menyimpan…' : 'Simpan Koreksi'}
              </button>
            </div>
          </form>
        {/if}

      <!-- ── COMPOSER MODE ────────────────────────────────────────── -->
      {:else if desktopStore.inspector.kind === 'composer'}
        <div class="pill-group" style="width: 100%;">
          <button
            type="button"
            class="pill-btn"
            style="flex: 1; justify-content: center;"
            class:active={compTab === 'iuran'}
            onclick={() => { compTab = 'iuran'; compFlow = 'Masuk'; compNominal = DEFAULT_MONTHLY_FEE; }}
          >
            Catat Iuran
          </button>
          <button
            type="button"
            class="pill-btn"
            style="flex: 1; justify-content: center;"
            class:active={compTab === 'operasional'}
            onclick={() => { compTab = 'operasional'; compFlow = 'Keluar'; compAnggota = '-'; }}
          >
            Operasional
          </button>
        </div>

        <form class="insp-section" onsubmit={onSubmitComposer}>
          {#if compTab === 'operasional'}
            <div class="form-field">
              <label for="comp-flow">Arus Kas</label>
              <select id="comp-flow" class="desk-select" bind:value={compFlow}>
                <option value="Keluar">Pengeluaran (−)</option>
                <option value="Masuk">Pemasukan Lain (+)</option>
              </select>
            </div>
          {/if}

          <div class="form-field">
            <label for="comp-kat">Kategori</label>
            <select id="comp-kat" class="desk-select" bind:value={compKategori} required>
              {#each compCategories as kat (kat.ID_Kategori)}
                <option value={kat.ID_Kategori}>{kat.Nama_Kategori}</option>
              {/each}
            </select>
          </div>

          {#if compTab === 'iuran'}
            <div style="display: grid; grid-template-columns: 1fr 90px; gap: 8px;">
              <div class="form-field">
                <label for="comp-bulan">Bulan Iuran</label>
                <select id="comp-bulan" class="desk-select" bind:value={compBulan}>
                  {#each NAMA_BULAN as b (b)}
                    <option value={b}>{b}</option>
                  {/each}
                </select>
              </div>
              <div class="form-field">
                <label for="comp-tahun">Tahun</label>
                <input id="comp-tahun" type="text" class="desk-input tabular" bind:value={compTahun} required />
              </div>
            </div>

            <div class="form-field">
              <div class="toolbar-row" style="gap: 6px;">
                <label for="comp-bulk-search" style="margin: 0;">Anggota ({compSelectedValidIds.length} dipilih)</label>
                <div style="display: flex; gap: 4px;">
                  <button
                    type="button"
                    class="btn btn-sm"
                    style="height: 24px; padding: 0 7px; font-size: 11px;"
                    onclick={selectAllUnpaidBulk}
                  >
                    Semua Belum Lunas
                  </button>
                  {#if compSelectedValidIds.length > 0}
                    <button
                      type="button"
                      class="btn btn-sm"
                      style="height: 24px; padding: 0 7px; font-size: 11px;"
                      onclick={clearBulkSelection}
                    >
                      Reset
                    </button>
                  {/if}
                </div>
              </div>
              <input
                id="comp-bulk-search"
                type="search"
                class="desk-input"
                placeholder="Filter nama anggota…"
                bind:value={compMemberSearch}
              />
              <div class="bulk-checklist" role="group" aria-label="Pilih Anggota Iuran">
                {#if compBulkRows.length === 0}
                  <div style="padding: 12px; font-size: 12px; color: var(--text-faint); text-align: center;">
                    Tidak ada anggota aktif yang cocok.
                  </div>
                {:else}
                  {#each compBulkRows as row (row.ang.ID_Anggota)}
                    <label class="bulk-check-item" class:disabled={row.disabled}>
                      <input
                        type="checkbox"
                        disabled={row.disabled}
                        checked={!row.disabled && compSelectedMemberIds.includes(row.ang.ID_Anggota)}
                        onchange={(e) => toggleBulkMember(row.ang.ID_Anggota, e.currentTarget.checked)}
                      />
                      <span style="flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap;">
                        {row.ang.Nama_Anggota}
                      </span>
                      <span class={row.tone} style="font-size: 10px; padding: 1px 6px;">{row.badge}</span>
                    </label>
                  {/each}
                {/if}
              </div>
            </div>
          {:else}
            <div class="form-field">
              <label for="comp-ang">Terkait Anggota (Opsional)</label>
              <select id="comp-ang" class="desk-select" bind:value={compAnggota}>
                <option value="-">— (Umum / Grup)</option>
                {#each appStore.anggota.filter((a) => a.Status_Aktif === 'Aktif') as ang (ang.ID_Anggota)}
                  <option value={ang.ID_Anggota}>{ang.Nama_Anggota}</option>
                {/each}
              </select>
            </div>
          {/if}

          <div class="form-field">
            <label for="comp-nominal">{compTab === 'iuran' ? 'Nominal per Anggota (Rp)' : 'Nominal (Rp)'}</label>
            <input
              id="comp-nominal"
              type="number"
              min="1"
              step="1000"
              class="desk-input tabular"
              bind:value={compNominal}
              required
            />
          </div>

          <div class="form-field">
            <label for="comp-tgl">Tanggal (Kosongkan = Sekarang)</label>
            <input id="comp-tgl" type="date" class="desk-input tabular" bind:value={compTanggal} />
          </div>

          <div class="form-field">
            <label for="comp-ket">Keterangan</label>
            <input
              id="comp-ket"
              type="text"
              class="desk-input"
              bind:value={compKeterangan}
              placeholder={compTab === 'iuran' ? 'Iuran Anggota' : 'Contoh: Beli ATK rapat'}
            />
          </div>

          {#if compTab === 'iuran' && compSelectedValidIds.length > 0}
            <div
              class="receipt-seal-banner"
              style="background: var(--accent-tint); border-color: var(--accent-border); color: var(--accent);"
            >
              <span class="tabular">{compSelectedValidIds.length} anggota dipilih</span>
              <span class="tabular money-sensitive">Total: {formatRp(compBulkTotal)}</span>
            </div>
          {/if}

          <button
            type="submit"
            class="btn btn-primary"
            disabled={busy || (compTab === 'iuran' && compSelectedValidIds.length === 0)}
          >
            {#if busy}
              Menyimpan…
            {:else if compTab === 'iuran' && compSelectedValidIds.length > 1}
              Simpan {compSelectedValidIds.length} Iuran ({formatRp(compBulkTotal)})
            {:else}
              Simpan Transaksi
            {/if}
          </button>
        </form>
      {/if}
    </div>
  </aside>
{/if}
