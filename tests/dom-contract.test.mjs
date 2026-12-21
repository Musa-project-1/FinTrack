/**
 * DOM contract tests — the regression guard for the modal harmonization work.
 *
 * The contract runs in two directions:
 *   forward — every id, tab and action a user can reach resolves to something
 *   reverse — every id the JavaScript looks up actually exists in the markup
 *
 * The reverse direction is the one that pays for itself. `updateCounterOps()`
 * read `#summary-ops-total`, which no fragment defined, so every keystroke in
 * the Kas Operasional tab threw a TypeError (fixed 2026-09-19). That class of
 * defect now fails here instead of in the browser.
 *
 * The markup is assembled from `src/svelte/shell/WorkspaceShell.svelte` +
 * `src/svelte/shell/modals/*.svelte` by `scripts/render-shells.mjs`, so those
 * Svelte shell files are the source of truth rather than the generated `index.html`.
 */
import { test } from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(import.meta.dirname, '..');

/* ── File discovery ─────────────────────────────────────────────── */

/**
 * Recursively collect files under a directory.
 * @param {string} dir Absolute or root-relative directory.
 * @returns {string[]} Root-relative POSIX paths.
 */
function walk(dir) {
  const abs = path.join(ROOT, dir);
  if (!fs.existsSync(abs)) return [];
  return fs.readdirSync(abs, { withFileTypes: true }).flatMap((entry) => {
    const rel = `${dir}/${entry.name}`;
    return entry.isDirectory() ? walk(rel) : [rel];
  });
}

/**
 * The Svelte workspace shell and modal components rendered into `index.html` by `scripts/render-shells.mjs`.
 */
const SHELL_SVELTE_FILES = [
  'src/svelte/shell/WorkspaceShell.svelte',
  ...walk('src/svelte/shell/modals').filter((f) => f.endsWith('.svelte'))
];

/**
 * Standalone pages that ship their own Svelte shell markup and scripts.
 * Kept separate from `SHELL_SVELTE_FILES` so shared element ids across distinct
 * documents (like `#group-pin` in GroupPinModal vs OnboardingShell) are excluded
 * from the single-document duplicate-id check.
 */
const STANDALONE_PAGES = [
  'src/svelte/pages/OnboardingShell.svelte',
  'src/svelte/pages/PrivacyShell.svelte',
  'src/pages/native-auth.html'
];

/** Every authored markup file and Svelte component a literal lookup may resolve in. */
const SVELTE_FILES = walk('src/svelte').filter((f) => f.endsWith('.svelte'));
const HTML_FILES = ['index.html'];
const MARKUP_FILES = [...HTML_FILES, ...STANDALONE_PAGES, ...SVELTE_FILES];

/** Every authored client module (.js / .ts, excluding type declarations and compiled bundles). */
const JS_FILES = walk('src').filter(
  (f) =>
    (f.endsWith('.js') || (f.endsWith('.ts') && !f.endsWith('.d.ts'))) &&
    !f.endsWith('svelte-dashboard.js') &&
    !f.endsWith('svelte-onboarding.js')
);

const read = (rel) => fs.readFileSync(path.join(ROOT, rel), 'utf8');

/**
 * Collect the distinct values of an attribute across every markup file.
 * @param {string} attribute
 * @param {string[]} [files]
 * @returns {Set<string>}
 */
function attrValues(attribute, files = [...MARKUP_FILES, ...JS_FILES]) {
  const found = new Set();
  const pattern = new RegExp(`\\s${attribute}="([^"]+)"`, 'g');
  for (const file of files) {
    for (const match of read(file).matchAll(pattern)) found.add(match[1]);
  }
  return found;
}

/** Every `id="..."` defined in static markup or Svelte templates (ignoring dynamic `{...}` ids). */
function elementIds() {
  const ids = new Map();
  for (const file of MARKUP_FILES) {
    for (const match of read(file).matchAll(/\sid="([^"{]+)"/g)) {
      if (!ids.has(match[1])) ids.set(match[1], file);
    }
  }
  return ids;
}

/**
 * Every `id="..."` a markup file defines, including duplicates.
 * Defaults to the assembled app document; a standalone page is a separate
 * document, so sharing an id with it is not a collision.
 * @param {string[]} [files]
 */
function allIdOccurrences(files = SHELL_SVELTE_FILES) {
  const occurrences = [];
  for (const file of files) {
    for (const match of read(file).matchAll(/\sid="([^"]+)"/g)) {
      occurrences.push({ id: match[1], file });
    }
  }
  return occurrences;
}

/**
 * Literal ids the JavaScript resolves through the DOM.
 *
 * Only string literals are collected; a lookup built from a variable cannot be
 * checked statically and is deliberately skipped rather than guessed at.
 * @returns {{id: string, file: string, line: number}[]}
 */
function jsLookups() {
  const lookups = [];
  for (const file of JS_FILES) {
    read(file).split('\n').forEach((line, index) => {
      for (const match of line.matchAll(/(?:getElementById\(\s*'([^']+)'|(?:getInput|getSelect|requiredField)\(\s*['"]([^'"]+)['"])\s*\)/g)) {
        lookups.push({ id: match[1] || match[2], file, line: index + 1 });
      }
      for (const match of line.matchAll(/querySelector(?:All)?\(\s*'#([^'\s.,:>[\]()+]+)'/g)) {
        lookups.push({ id: match[1], file, line: index + 1 });
      }
    });
  }
  return lookups;
}

/**
 * Lookups that intentionally point at an element that no fragment defines.
 *
 * Every entry is either an alternative id in an `a || b` fallback whose primary
 * exists, or a null-guarded lookup left behind when a component was removed.
 * Nothing here is a crash path — see the per-entry reason. Adding an entry is a
 * deliberate act; if a lookup here becomes resolvable again, delete its row and
 * this test will tell you (see the "allow-list has no stale rows" test).
 */
const TOLERATED_LOOKUPS = new Map([


  ['container-checkbox-anggota', 'alternative in `#iuran-checkbox-anggota || …`; primary exists, result is null-guarded'],
  ['btn-header-menu-mobile', 'removed during header unification; collected via `.filter(Boolean)`'],
  ['header-dropdown', 'header dropdown was removed when the menu became #modal-menu; every lookup is null-guarded'],

]);

/* ── Forward direction ──────────────────────────────────────────── */

/** The 24 dialog overlays the harmonization plan covers. */
const MODAL_IDS = [
  'modal-transaksi', 'modal-edit-transaksi', 'modal-hapus', 'modal-confirm-action',
  'modal-kelola-master', 'modal-edit-master-anggota', 'modal-edit-master-kategori',
  'modal-audit-log', 'modal-offline-queue',
  'modal-profil-anggota', 'modal-export', 'modal-menu', 'modal-quickpay', 'modal-login',
  'modal-logout', 'modal-about', 'modal-group-pin', 'modal-groups', 'modal-group-admin',
  'modal-group-credentials', 'modal-tampilan', 'modal-faq', 'modal-bayar-anggota', 'modal-struk'
];

test('every dialog overlay the plan covers still exists', () => {
  const ids = elementIds();
  const missing = MODAL_IDS.filter((id) => !ids.has(id));
  assert.deepEqual(missing, [], `missing modal dialog roots: ${missing.join(', ')}`);
});

test('no element id is defined twice', () => {
  const seen = new Map();
  const duplicates = [];
  for (const { id, file } of allIdOccurrences()) {
    if (seen.has(id)) duplicates.push(`#${id} (${seen.get(id)} and ${file})`);
    else seen.set(id, file);
  }
  assert.deepEqual(duplicates, [], `duplicate ids break getElementById: ${duplicates.join(', ')}`);
});

test('no static element id is defined twice across Svelte components', () => {
  const seen = new Map();
  const duplicates = [];
  const islandSvelteFiles = SVELTE_FILES.filter(
    (f) => !f.startsWith('src/svelte/shell/') && !f.startsWith('src/svelte/pages/')
  );
  for (const file of islandSvelteFiles) {
    for (const match of read(file).matchAll(/\sid="([^"{]+)"/g)) {
      if (seen.has(match[1])) duplicates.push(`#${match[1]} (${seen.get(match[1])} and ${file})`);
      else seen.set(match[1], file);
    }
  }
  assert.deepEqual(duplicates, [], `duplicate Svelte ids break getElementById: ${duplicates.join(', ')}`);
});

test('every tab button targets a real tab panel', () => {
  const ids = elementIds();
  // switchTab() matches a panel by `content.id === tabName` or `content.id === 'tab-' + tabName`.
  const unresolved = [...attrValues('data-tab', MARKUP_FILES)]
    .filter((tab) => !ids.has(tab) && !ids.has(`tab-${tab}`));
  assert.deepEqual(unresolved, [], `data-tab values with no matching panel: ${unresolved.join(', ')}`);
});

test('every aria-labelledby points at an element that exists', () => {
  const ids = elementIds();
  const dangling = [];
  for (const file of MARKUP_FILES) {
    for (const match of read(file).matchAll(/aria-labelledby="([^"]+)"/g)) {
      for (const ref of match[1].trim().split(/\s+/)) {
        if (!ids.has(ref)) dangling.push(`${ref} (${file})`);
      }
    }
  }
  assert.deepEqual(dangling, [], `aria-labelledby references a missing id: ${dangling.join(', ')}`);
});

test('every label for= points at an input that exists', () => {
  const ids = elementIds();
  const dangling = [];
  for (const file of MARKUP_FILES) {
    for (const match of read(file).matchAll(/<label[^>]*\sfor="([^"{]+)"/g)) {
      if (!ids.has(match[1])) dangling.push(`${match[1]} (${file})`);
    }
  }
  assert.deepEqual(dangling, [], `label[for] references a missing id: ${dangling.join(', ')}`);
});

test('every data-action emitted by the markup or the renderers is handled', () => {
  // Handled either by the delegated switch in src/svelte/action-router.ts
  // or directly via a native Svelte onclick={...} handler on the same element.
  const handled = new Set(
    [...read('src/svelte/action-router.ts').matchAll(/case\s+'([a-z0-9-]+)':/g)].map((match) => match[1])
  );
  for (const file of MARKUP_FILES) {
    const src = read(file);
    for (const tag of src.matchAll(/<(?:button|a|div|span)\b[^>]*\bdata-action="([a-z0-9-]+)"[^>]*>/g)) {
      if (/\bonclick=\{/.test(tag[0])) handled.add(tag[1]);
    }
  }
  const emitted = attrValues('data-action');
  const unhandled = [...emitted].filter((action) => !handled.has(action));
  assert.deepEqual(unhandled, [], `data-action with no handler in action-router.ts or native Svelte onclick: ${unhandled.join(', ')}`);
});

test('modal-confirm-action buttons have valid data-actions', () => {
  const modalHtml = read('src/svelte/shell/modals/TransactionsModals.svelte');
  assert.match(modalHtml, /data-action="cancel-confirm-action"/);
  assert.match(modalHtml, /data-action="confirm-action-submit"/);
});

/* ── Reverse direction ──────────────────────────────────────────── */

test('every literal DOM lookup in src/ resolves to a real element', () => {
  const ids = elementIds();
  const unresolved = jsLookups()
    .filter((lookup) => !ids.has(lookup.id) && !TOLERATED_LOOKUPS.has(lookup.id))
    .map((lookup) => `#${lookup.id} (${lookup.file}:${lookup.line})`);

  assert.deepEqual(
    unresolved,
    [],
    'a lookup points at an id no fragment defines — this throws at runtime:\n' +
      unresolved.join('\n')
  );
});

test('the tolerated-lookup allow-list has no stale rows', () => {
  const ids = elementIds();
  const referenced = new Set(jsLookups().map((lookup) => lookup.id));
  const stale = [...TOLERATED_LOOKUPS.keys()].filter(
    (id) => ids.has(id) || !referenced.has(id)
  );

  assert.deepEqual(
    stale,
    [],
    'these allow-list rows are obsolete — either the id now exists or nothing looks it up any more:\n' +
      stale.join('\n')
  );
});

/* ── Service Worker contracts ───────────────────────────────────── */

test('sw.js enforces cache scoping, normalized /api/ bypass, and CORS-only CDN caching', () => {
  const sw = read('sw.js');

  // Must scope caches.match to CACHE_NAME
  assert.match(sw, /caches\.match\([^)]+cacheName:\s*CACHE_NAME/);

  // Must bypass /api/ across double-slash, percent-encoded, and case variants
  assert.match(sw, /function normalizePathname\(pathname\)/);
  assert.match(sw, /decodeURIComponent\(pathname\)/);
  assert.match(sw, /function isApiRequest\(url\)/);
  assert.ok(sw.includes('/^\\/+api(\\/|$)/i'));
  assert.match(sw, /if \(isApiRequest\(url\)\) return;/);

  // Must provide offline navigation fallback
  assert.match(sw, /event\.request\.mode === ['"]navigate['"]/);

  // Must enforce HTTPS CORS-only CDN caching (no opaque response caching)
  assert.match(sw, /url\.protocol === ['"]https:['"] && CDN_HOSTS\.includes\(url\.hostname\)/);
  assert.match(sw, /response && response\.ok && !response\.redirected/);
  assert.doesNotMatch(sw, /response\.type\s*===\s*['"]opaque['"]/);
});

test('modal-menu avoids auto-focusing search input on mobile viewports', () => {
  const modalJs = read('src/svelte/ui/modal.ts');
  assert.match(modalJs, /isMobile && id === 'modal-menu'/);
  assert.match(modalJs, /pointer:\s*coarse/);
});
