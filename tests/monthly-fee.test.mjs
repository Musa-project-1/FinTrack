import { test } from 'node:test';
import assert from 'node:assert/strict';

const { setMonthlyFee, validateSnapshot, WRITE_HANDLERS } = await import('../api/_group-write.ts');
const { DEFAULT_MONTHLY_FEE, resolveMonthlyFee, parseMonthlyFeeInput } = await import('../src/svelte/core/config.ts');

const GID = 'GRP-FEE1';
const NO_HEADERS = {};

test('resolveMonthlyFee falls back to DEFAULT_MONTHLY_FEE for legacy or out-of-range inputs', () => {
  assert.equal(resolveMonthlyFee(undefined), DEFAULT_MONTHLY_FEE);
  assert.equal(resolveMonthlyFee(null), DEFAULT_MONTHLY_FEE);
  assert.equal(resolveMonthlyFee(0), DEFAULT_MONTHLY_FEE);
  assert.equal(resolveMonthlyFee(500), DEFAULT_MONTHLY_FEE);
  assert.equal(resolveMonthlyFee(200_000_000), DEFAULT_MONTHLY_FEE);
  assert.equal(resolveMonthlyFee(25_000), 25_000);
  assert.equal(resolveMonthlyFee('15000'), 15_000);
});

test('parseMonthlyFeeInput validates Rupiah formatting and bounds', () => {
  assert.deepEqual(parseMonthlyFeeInput('Rp 25.000'), { value: 25_000 });
  assert.deepEqual(parseMonthlyFeeInput(1000), { value: 1000 });
  assert.deepEqual(parseMonthlyFeeInput(100_000_000), { value: 100_000_000 });
  for (const bad of ['', 'abc', -1000, 999, 100_000_001, 12500.5, '1000.5', '12.50', null, undefined]) {
    const res = parseMonthlyFeeInput(bad);
    assert.ok('error' in res, `expected rejection for ${String(bad)}`);
  }
});

test('setMonthlyFee rejects invalid values and patches Firestore on valid input', async () => {
  for (const bad of [undefined, null, '', 0, -5000, 999, 100_000_001, 12500.5, 'abc', {}]) {
    const res = await setMonthlyFee(GID, { monthlyFee: bad }, NO_HEADERS);
    assert.equal(res.status, false);
  }

  const originalFetch = globalThis.fetch;
  const patches = [];
  try {
    globalThis.fetch = async (url, options) => {
      if (options?.method === 'PATCH') {
        patches.push({ url: String(url), body: JSON.parse(options.body) });
        return { ok: true, status: 200, json: async () => ({}) };
      }
      return { ok: true, status: 200, json: async () => ({ writeResults: [{}] }) };
    };

    const res = await setMonthlyFee(GID, { monthlyFee: '25.000' }, { Authorization: 'Bearer test' });
    assert.equal(res.status, true);
    assert.equal(res.data.monthlyFee, 25_000);
    const settingsPatch = patches.find((p) => p.url.includes('/settings/'));
    assert.ok(settingsPatch, 'expected PATCH to settings document');
    assert.equal(settingsPatch.body.fields.monthlyFee.integerValue, '25000');
  } finally {
    globalThis.fetch = originalFetch;
  }

  assert.equal(typeof WRITE_HANDLERS.setMonthlyFee, 'function');
});

test('validateSnapshot preserves valid monthlyFee and stays compatible with legacy snapshots', () => {
  const okSnap = validateSnapshot({ anggota: [], kategori: [], transaksi: [], monthlyFee: 20_000 });
  assert.equal(okSnap.valid, true);
  assert.equal(okSnap.data.monthlyFee, 20_000);

  const legacySnap = validateSnapshot({ anggota: [], kategori: [], transaksi: [] });
  assert.equal(legacySnap.valid, true);
  assert.equal(legacySnap.data.monthlyFee, undefined);

  const badSnap = validateSnapshot({ anggota: [], kategori: [], transaksi: [], monthlyFee: 500 });
  assert.equal(badSnap.valid, false);
});
