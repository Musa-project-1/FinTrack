/**
 * Native desktop export, print, and WhatsApp reminder helpers.
 * Uses strict formula escaping (escapeCsvFormula / formatReportToCSV),
 * HTML escaping (escapeHtml), and Tauri native bridges with browser fallback.
 */
import { NAMA_BULAN } from 'finkas/core/config';
import {
  buildMonthlyCashReport,
  escapeCsvFormula,
  formatReportToCSV,
  formatReportToHTML,
} from 'finkas/core/cash-report';
import { billingPeriod, createDuesLedger } from 'finkas/core/dues';
import {
  isNativeApp,
  nativeOpenExternal,
  nativePrintHtml,
  nativeSaveText,
  writeClipboardText,
} from 'finkas/core/native-bridge';
import { isUnsyncedTempId } from 'finkas/core/offline';
import { getActiveGroupId, getGroupName, getState } from 'finkas/core/state';
import { escapeHtml, formatRp, revealFileAction, showToast } from 'finkas/core/utils';
import type { Transaksi } from '../../../src/types/finkas';

const saveTextDocument = async (filename: string, content: string, mimeType: string): Promise<{ saved: boolean; path?: string | null }> => {
  if (isNativeApp()) {
    return nativeSaveText(filename, content, mimeType);
  }
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  URL.revokeObjectURL(url);
  return { saved: true, path: null };
};

export const printHtmlDocument = async (title: string, html: string): Promise<void> => {
  if (isNativeApp()) {
    try {
      const res = await nativePrintHtml(title, html);
      if (!res.opened) showToast('Pratinjau cetak tidak dapat dibuka.', 'warning');
    } catch {
      showToast('Gagal menyiapkan pratinjau cetak.', 'error');
    }
    return;
  }
  const pw = window.open('', '_blank', 'width=860,height=720');
  if (!pw) {
    showToast('Izinkan pop-up untuk mencetak dokumen.', 'warning');
    return;
  }
  pw.document.open();
  pw.document.write(html);
  pw.document.close();
  try { pw.opener = null; } catch {}
  pw.focus();
  setTimeout(() => {
    try { pw.print(); } catch {}
  }, 250);
};

export const openExternalSafe = async (url: string): Promise<void> => {
  if (isNativeApp()) {
    await nativeOpenExternal(url);
    return;
  }
  window.open(url, '_blank', 'noopener,noreferrer');
};

export const exportLedgerCsv = async (rows?: Transaksi[]): Promise<void> => {
  const state = getState();
  const list = rows ?? state.transaksi;
  if (!list.length) {
    showToast('Tidak ada transaksi untuk diekspor.', 'warning');
    return;
  }
  const header = [
    'ID Transaksi',
    'Waktu (WIB)',
    'Tipe Arus',
    'Kategori',
    'Anggota',
    'Bulan Iuran',
    'Tahun Iuran',
    'Nominal',
    'Keterangan',
  ];
  const lines = [header.map((h) => escapeCsvFormula(h, false)).join(';')];
  const katById = new Map(state.kategori.map((k) => [k.ID_Kategori, k.Nama_Kategori]));
  const angById = new Map(state.anggota.map((a) => [a.ID_Anggota, a.Nama_Anggota]));

  [...list]
    .sort((a, b) => Date.parse(a.Timestamp) - Date.parse(b.Timestamp))
    .forEach((row) => {
      const date = new Date(row.Timestamp);
      const waktu = Number.isFinite(date.valueOf())
        ? date.toLocaleString('id-ID', {
            timeZone: 'Asia/Jakarta',
            day: '2-digit',
            month: 'short',
            year: 'numeric',
            hour: '2-digit',
            minute: '2-digit',
          })
        : '-';
      lines.push([
        escapeCsvFormula(row.ID_Transaksi),
        escapeCsvFormula(waktu),
        escapeCsvFormula(row.Tipe_Arus),
        escapeCsvFormula(katById.get(row.ID_Kategori) || row.ID_Kategori || '-'),
        escapeCsvFormula(row.ID_Anggota && row.ID_Anggota !== '-' ? (angById.get(row.ID_Anggota) || row.ID_Anggota) : '-'),
        escapeCsvFormula(row.Bulan_Iuran || '-'),
        escapeCsvFormula(row.Tahun_Iuran || '-'),
        escapeCsvFormula(row.Nominal, true),
        escapeCsvFormula(row.Keterangan || ''),
      ].join(';'));
    });

  const content = '\uFEFF' + lines.join('\r\n');
  const gid = getActiveGroupId() || 'kas';
  const filename = `Riwayat_Kas_${gid}_${new Date().toISOString().slice(0, 10)}.csv`;
  try {
    const res = await saveTextDocument(filename, content, 'text/csv;charset=utf-8');
    if (res.saved) {
      showToast('File CSV riwayat kas berhasil disimpan.', 'success', revealFileAction(res.path));
    }
  } catch {
    showToast('Gagal menyimpan file CSV.', 'error');
  }
};

export const exportMonthlyCashReportCsv = async (report: ReturnType<typeof buildMonthlyCashReport>): Promise<void> => {
  if (report.hasErrors) {
    showToast('Ekspor diblokir: perbaiki data transaksi invalid terlebih dahulu.', 'error');
    return;
  }
  try {
    const csv = formatReportToCSV(report, ';', { strict: true });
    const gid = getActiveGroupId() || 'kas';
    const filename = `Laporan_Kas_${gid}_${report.month}.csv`;
    const res = await saveTextDocument(filename, csv, 'text/csv;charset=utf-8');
    if (res.saved) {
      showToast(`Laporan kas ${report.month} (CSV) tersimpan.`, 'success', revealFileAction(res.path));
    }
  } catch (err) {
    showToast(err instanceof Error ? err.message : 'Gagal mengekspor CSV laporan kas.', 'error');
  }
};

export const printMonthlyCashReport = async (report: ReturnType<typeof buildMonthlyCashReport>): Promise<void> => {
  if (report.hasErrors) {
    showToast('Cetak diblokir: perbaiki data transaksi invalid terlebih dahulu.', 'error');
    return;
  }
  const groupName = getGroupName(getActiveGroupId()) || 'Finkas';
  const html = formatReportToHTML(report, { groupName });
  await printHtmlDocument(`Laporan Kas ${report.month}`, html);
};

export const copyDuesReminderWa = async (): Promise<void> => {
  const state = getState();
  const now = new Date();
  const ledger = createDuesLedger(state, { now });
  const unpaid = ledger.members
    .filter((m) => m.arrears > 0)
    .sort((a, b) => a.ang.Nama_Anggota.localeCompare(b.ang.Nama_Anggota));

  if (unpaid.length === 0) {
    showToast('Semua anggota sudah lunas untuk periode berjalan.', 'success');
    return;
  }
  const current = billingPeriod(now);
  const groupName = getGroupName(getActiveGroupId()) || 'Kas';
  const lines = [
    `Pengingat Iuran ${groupName} s.d. ${NAMA_BULAN[current.monthIndex]} ${current.year}:`,
    '',
    ...unpaid.map((m, idx) => `${idx + 1}. ${m.ang.Nama_Anggota} — ${formatRp(m.arrears)} (${m.unpaidMonths} bln)`),
    '',
    'Mohon segera dilunasi ke bendahara. Terima kasih.',
  ];
  try {
    await writeClipboardText(lines.join('\n'));
    showToast('Pengingat tunggakan WA disalin ke clipboard.', 'success');
  } catch {
    showToast('Gagal menyalin ke clipboard.', 'error');
  }
};

export const printAnnualDuesRecap = async (year: number): Promise<void> => {
  const state = getState();
  const activeMembers = state.anggota.filter((a) => a.Status_Aktif === 'Aktif');
  if (activeMembers.length === 0) {
    showToast('Tidak ada anggota aktif untuk dicetak.', 'warning');
    return;
  }
  const ledger = createDuesLedger(state, { year });
  const monthTotals = Array<number>(12).fill(0);
  const rowsHtml = activeMembers
    .sort((a, b) => a.Nama_Anggota.localeCompare(b.Nama_Anggota))
    .map((ang, idx) => {
      const cells = NAMA_BULAN.map((_, mIdx) => {
        const m = ledger.getMonth(ang, mIdx, year);
        if (!m.owed) return '<td style="text-align:center;color:#94a3b8;">—</td>';
        if (m.status === 'paid') {
          monthTotals[mIdx] += 1;
          return '<td style="text-align:center;color:#0284c7;font-weight:700;">&#10003;</td>';
        }
        if (m.status === 'partial') {
          return `<td style="text-align:center;color:#b45309;font-weight:600;">${escapeHtml(formatRp(m.paid))}</td>`;
        }
        return '<td style="text-align:center;"></td>';
      }).join('');
      return `<tr><td style="text-align:center;">${idx + 1}</td><td style="padding-left:8px;">${escapeHtml(ang.Nama_Anggota)}</td>${cells}</tr>`;
    })
    .join('');

  const groupName = escapeHtml(getGroupName(getActiveGroupId()) || 'Finkas');
  const html = `<!doctype html><html lang="id"><head><meta charset="utf-8"><title>Rekap Iuran ${year}</title>
    <style>
      body{font-family:'Segoe UI',system-ui,sans-serif;padding:20px;color:#0b1526}
      h1{text-align:center;font-size:18px;margin:0 0 4px}
      p.sub{text-align:center;font-size:12px;color:#4b5c74;margin:0 0 16px}
      table{width:100%;border-collapse:collapse;font-size:11.5px}
      th,td{border:1px solid #cbd5e1;padding:6px 4px}
      th{background:#ebf1f8;text-transform:uppercase;font-size:10.5px}
      @media print{@page{size:landscape;margin:12mm}}
    </style></head><body>
    <h1>${groupName} — Rekap Iuran Tahun ${year}</h1>
    <p class="sub">Dicetak: ${escapeHtml(new Date().toLocaleString('id-ID', { timeZone: 'Asia/Jakarta' }))} WIB</p>
    <table><thead><tr><th style="width:28px;">No</th><th style="text-align:left;padding-left:8px;width:180px;">Nama Anggota</th>${NAMA_BULAN.map((b) => `<th>${b.slice(0, 3)}</th>`).join('')}</tr></thead>
    <tbody>${rowsHtml}<tr style="background:#f1f5f9;font-weight:700;"><td colspan="2" style="padding-left:8px;">Total Lunas</td>${monthTotals.map((n) => `<td style="text-align:center;">${n}</td>`).join('')}</tr></tbody></table></body></html>`;

  await printHtmlDocument(`Rekap Iuran ${year}`, html);
};

export const printSingleReceipt = async (trx: Transaksi): Promise<void> => {
  const state = getState();
  const groupName = getGroupName(getActiveGroupId()) || 'Finkas';
  const incoming = trx.Tipe_Arus === 'Masuk';
  const pending = isUnsyncedTempId(trx.ID_Transaksi);
  const date = new Date(trx.Timestamp);
  const dateLabel = Number.isFinite(date.valueOf())
    ? `${date.toLocaleString('id-ID', { timeZone: 'Asia/Jakarta', dateStyle: 'long', timeStyle: 'short' })} WIB`
    : '—';
  const kat = state.kategori.find((k) => k.ID_Kategori === trx.ID_Kategori)?.Nama_Kategori || '—';
  const ang = trx.ID_Anggota && trx.ID_Anggota !== '-'
    ? state.anggota.find((a) => a.ID_Anggota === trx.ID_Anggota)?.Nama_Anggota || '—'
    : null;
  const seal = pending ? 'MENUNGGU SINKRON' : incoming ? 'TERVERIFIKASI · KAS SAH' : 'TERCATAT · ARSIP KAS';
  const amountColor = incoming ? '#0284c7' : '#0b1526';

  const html = `<!doctype html><html lang="id"><head><meta charset="utf-8"><title>Struk ${escapeHtml(trx.ID_Transaksi)}</title>
    <style>
      body{font-family:'JetBrains Mono',ui-monospace,monospace;color:#0b1526;padding:24px;max-width:360px;margin:0 auto}
      header{text-align:center;border-bottom:1px dashed #94a3b8;padding-bottom:12px;margin-bottom:14px}
      h1{font-size:16px;margin:0 0 4px}
      .amt{font-size:24px;font-weight:800;text-align:center;margin:14px 0;color:${amountColor}}
      dl{display:grid;grid-template-columns:110px 1fr;gap:6px 10px;font-size:12px;margin:0}
      dt{color:#4b5c74} dd{margin:0;font-weight:600;word-break:break-word}
      footer{margin-top:16px;padding-top:12px;border-top:1px dashed #94a3b8;text-align:center;font-size:11px;font-weight:700}
    </style></head><body>
    <header><h1>Finkas · Bukti Transaksi</h1><div>${escapeHtml(groupName)} · ${escapeHtml(trx.ID_Transaksi)}</div></header>
    <div class="amt">${incoming ? '+' : '−'}${escapeHtml(formatRp(trx.Nominal))}</div>
    <dl>
      <dt>Waktu</dt><dd>${escapeHtml(dateLabel)}</dd>
      <dt>Arus Kas</dt><dd>${escapeHtml(trx.Tipe_Arus)}</dd>
      <dt>Kategori</dt><dd>${escapeHtml(kat)}</dd>
      ${ang ? `<dt>Anggota</dt><dd>${escapeHtml(ang)}</dd>` : ''}
      ${trx.Bulan_Iuran && trx.Bulan_Iuran !== '-' ? `<dt>Periode</dt><dd>${escapeHtml(`${trx.Bulan_Iuran} ${trx.Tahun_Iuran}`)}</dd>` : ''}
      <dt>Keterangan</dt><dd>${escapeHtml(trx.Keterangan || '—')}</dd>
    </dl>
    <footer>${escapeHtml(seal)}</footer></body></html>`;

  await printHtmlDocument(`Struk ${trx.ID_Transaksi}`, html);
};
