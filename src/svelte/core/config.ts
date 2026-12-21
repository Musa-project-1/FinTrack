/**
 * @module config
 * Centralized configuration for Finkas.
 *
 * The client never holds Firestore credentials: all data access goes through
 * the serverless endpoints declared in `API`, authenticated with a signed
 * session token (see core/state.ts).
 */

/** Serverless API endpoints (Vercel functions under /api). */
export const API = {
  DATA: '/api/data',
  LOGIN: '/api/login',
  LOGIN_GOOGLE: '/api/login-google',
  GROUP_ADMIN: '/api/create-group',
  VERIFY_PIN: '/api/verify-group-pin',
  LOGOUT: '/api/logout'
};

/** Indonesian month names (0-indexed: NAMA_BULAN[0] = "Januari") */
export const NAMA_BULAN = [
  'Januari', 'Februari', 'Maret', 'April', 'Mei', 'Juni',
  'Juli', 'Agustus', 'September', 'Oktober', 'November', 'Desember'
];

/** IndexedDB constants for offline queue */
export const OFFLINE_DB_NAME = 'finkas-offline-db';
export const OFFLINE_DB_VERSION = 1;
export const OFFLINE_STORE_NAME = 'offline-transactions';

/** Default monthly contribution amount (Rp) */
export const DEFAULT_MONTHLY_FEE = 10000;
export const MIN_MONTHLY_FEE = 1000;
export const MAX_MONTHLY_FEE = 100_000_000;

/** Safely normalize a stored monthly fee with legacy fallback to DEFAULT_MONTHLY_FEE. */
export const resolveMonthlyFee = (raw: unknown): number => {
  const n = typeof raw === 'number' ? raw : (typeof raw === 'string' && /^\d+$/.test(raw.trim()) ? Number(raw.trim()) : NaN);
  return Number.isSafeInteger(n) && n >= MIN_MONTHLY_FEE && n <= MAX_MONTHLY_FEE ? n : DEFAULT_MONTHLY_FEE;
};

/** Strictly validate an integer monthly fee for writes (`1.000` – `100.000.000`). */
export const parseMonthlyFeeInput = (raw: unknown): { value: number } | { error: string } => {
  let n: number;
  if (typeof raw === 'number') {
    n = raw;
  } else if (typeof raw === 'string') {
    const cleaned = raw.trim().replace(/^rp\.?\s*/i, '').replace(/\s+/g, '');
    if (!/^(?:\d+|\d{1,3}(?:\.\d{3})+)$/.test(cleaned)) {
      return { error: 'Nominal iuran bulanan harus berupa angka bulat positif.' };
    }
    n = Number(cleaned.replace(/\./g, ''));
  } else {
    return { error: 'Nominal iuran bulanan harus berupa angka bulat positif.' };
  }
  if (!Number.isSafeInteger(n) || n < MIN_MONTHLY_FEE || n > MAX_MONTHLY_FEE) {
    return { error: 'Nominal iuran bulanan harus antara Rp1.000 hingga Rp100.000.000.' };
  }
  return { value: n };
};

/** Newest ledger row first. Invalid timestamps sort last, never to the top. */
export const byNewestTimestamp = (a: {Timestamp?: string}, b: {Timestamp?: string}) => {
  const tb = new Date(b?.Timestamp || 0).getTime();
  const ta = new Date(a?.Timestamp || 0).getTime();
  return (Number.isNaN(tb) ? 0 : tb) - (Number.isNaN(ta) ? 0 : ta);
};

/** WhatsApp group reminder date range start */
export const GROUP_START_YEAR = 2025;
export const GROUP_START_MONTH = 11;

/* ── Storage keys ────────────────────────────────────────────────── */

/** localStorage: per-group data cache. */
export const CACHE_KEY = 'finkas_cache';
export const THEME_KEY = 'theme';
export const ACTIVE_GROUP_KEY = 'finkas_active_group';
export const ACTIVE_GROUP_NAME_KEY = 'finkas_active_group_name';
export const ONBOARDING_SEEN_KEY = 'finkas_onboarding_seen';
export const GA_ID_KEY = 'finkas_ga_id';

/**
 * localStorage keys: bearer session tokens (HMAC signed with explicit TTL exp).
 * Persisted in localStorage for seamless treasurer workflow across tabs and restarts.
 */
export const ADMIN_SESSION_KEY = 'finkas_admin_session';
export const ADMIN_ROLE_KEY = 'finkas_admin_role';
export const ADMIN_EMAIL_KEY = 'finkas_admin_email';
export const ADMIN_VIEW_MODE_KEY = 'finkas_admin_view_mode';
export const GROUP_SESSIONS_KEY = 'finkas_group_sessions';
export const GROUP_OPEN_KEY = 'finkas_group_open';

/** ID grup bawaan untuk data lama sebelum multi-grup (fallback bila kosong). */
export const DEFAULT_GROUP_ID = 'utama';

/** Google OAuth Web Client ID (public by design). */
export const GOOGLE_CLIENT_ID = '837369279315-f8s1pp1c16gtoili3104bn5qv9nd0385.apps.googleusercontent.com';

/** Google Analytics 4 Measurement ID (kosongkan jika tanpa analitik) */
export const GA_MEASUREMENT_ID = '';
