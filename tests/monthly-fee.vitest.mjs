import { describe, it, expect } from 'vitest';
import { createDuesLedger } from '../src/svelte/core/dues';

describe('per-group monthlyFee dues calculation', () => {
  it('uses state.monthlyFee when explicit monthlyFee option is omitted', () => {
    const state = {
      anggota: [{ ID_Anggota: 'A1', Nama_Anggota: 'Budi', Status_Aktif: 'Aktif' }],
      kategori: [],
      transaksi: [{
        ID_Transaksi: 'T1',
        Timestamp: '2026-01-10T05:00:00Z',
        Tipe_Arus: 'Masuk',
        ID_Kategori: 'KAT-M1',
        ID_Anggota: 'A1',
        Bulan_Iuran: 'Januari',
        Tahun_Iuran: '2026',
        Nominal: 10_000,
        Keterangan: 'Cicil'
      }],
      skippedMonths: [],
      kasStart: '01-2026',
      monthlyFee: 25_000,
      paymentAccount: null
    };
    const ledger = createDuesLedger(state, { now: new Date('2026-01-15T05:00:00Z'), year: 2026 });
    expect(ledger.monthlyFee).toBe(25_000);
    const jan = ledger.getMonth(state.anggota[0], 0, 2026);
    expect(jan.status).toBe('partial');
    expect(jan.remaining).toBe(15_000);
  });
});
