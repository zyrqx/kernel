(() => {
'use strict';

const LIVE = document.body.dataset.live === '1';
const $ = (id) => document.getElementById(id);
const canvas = $('map');
const ctx = canvas.getContext('2d');
const reduceMotion = matchMedia('(prefers-reduced-motion: reduce)').matches;

const KIND = ['imports', 're-exports', 'dynamically imports', 'requires'];
const SPACING = 15;
// Folder colours stay muted (see THEMES) so the green selection and the ripple stand out.
const HUES = [200, 160, 330, 222, 135, 18, 186, 350, 240, 100, 172, 120];
const THEMES = {
  dark: {
    text: '#ece9e1', muted: '#9e998e', halo: 'rgba(15,14,12,0.9)', edge: [236, 233, 225], edgeAlpha: 0.08,
    cloud: 0.06, dim: 0.22, ground: '#0f0e0c', sat: 22, light: 62,
    accent: [14, 159, 120], info: [122, 150, 255], coral: [245, 142, 118], warn: [240, 169, 74], iconInk: 'rgba(15,14,12,0.85)',
  },
  light: {
    text: '#16181c', muted: '#656b75', halo: 'rgba(247,248,250,0.92)', edge: [22, 24, 28], edgeAlpha: 0.1,
    cloud: 0.05, dim: 0.25, ground: '#f7f8fa', sat: 20, light: 52,
    accent: [0, 169, 127], info: [74, 107, 224], coral: [217, 87, 63], warn: [199, 116, 20], iconInk: 'rgba(255,255,255,0.95)',
  },
};

let theme = 'dark';
let pal = THEMES.dark;
let data = null;
let m = null;
let sel = null;
let hover = -1;
let hlKind = null;
let tab = 'changes';
let lastVersion = null;
let updatedAt = null;
const flares = new Map();
const filters = { tests: true, types: true, cochange: false, cycles: true };
const view = { x: 0, y: 0, k: 1 };
let viewAnim = null;
let W = 0, H = 0, dpr = 1;

// ---------------------------------------------------------------- helpers

const esc = (s) => String(s).replace(/[&<>"']/g, (c) => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;', "'": '&#39;' }[c]));
const base = (p) => p.slice(p.lastIndexOf('/') + 1);
const dirOf = (p) => { const i = p.lastIndexOf('/'); return i < 0 ? '' : p.slice(0, i + 1); };
const plural = (n, w) => `${n.toLocaleString()} ${w}${n === 1 ? '' : 's'}`;
const isRunnable = (p) => /\.(test|spec)\./.test(base(p)) || p.split('/').includes('__tests__');
const shellQuote = (s) => (/^[A-Za-z0-9\-_.\/@:+=,]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`);

function rampAt(t) {
  t = Math.max(0, Math.min(1, t));
  return mix(pal.accent, pal.info, t);
}
const rgba = (c, a) => `rgba(${c[0]},${c[1]},${c[2]},${a})`;

function hslToRgb(h, s, l) {
  s /= 100; l /= 100;
  const k = (n) => (n + h / 30) % 12;
  const a = s * Math.min(l, 1 - l);
  const f = (n) => l - a * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)));
  return [Math.round(f(0) * 255), Math.round(f(8) * 255), Math.round(f(4) * 255)];
}

const icon = {
  copy: '<svg viewBox="0 0 20 20" aria-hidden="true"><rect x="7" y="7" width="10" height="10" rx="2"/><path d="M13 7V5a2 2 0 0 0-2-2H5a2 2 0 0 0-2 2v6a2 2 0 0 0 2 2h2"/></svg>',
  check: '<svg viewBox="0 0 20 20" aria-hidden="true"><path d="m4 10.5 4 4 8-9"/></svg>',
};

// ---------------------------------------------------------------- kinds of file

// Icons on a 16-unit grid, stroked; the same paths draw on the map and in the legend.
const KINDS = {
  entry: { label: 'Entry point', d: 'M5 3l8 5-8 5z' },
  route: { label: 'Route', d: 'M8 2v12M8 3.5h4.5L14 5l-1.5 1.5H8M8 8.5H3.5L2 10l1.5 1.5H8' },
  controller: { label: 'Controller', d: 'M2 8h8M7 4.5 10.5 8 7 11.5M13.5 3v10' },
  middleware: { label: 'Middleware', d: 'M2.5 3h11L9 8.5V13l-2-1V8.5z' },
  service: { label: 'Service', d: 'M10.2 8a2.2 2.2 0 1 1-4.4 0a2.2 2.2 0 1 1 4.4 0zM8 2v2.2M8 11.8V14M2 8h2.2M11.8 8H14M3.8 3.8l1.5 1.5M10.7 10.7l1.5 1.5M3.8 12.2l1.5-1.5M10.7 5.3l1.5-1.5' },
  model: { label: 'Model', d: 'M3 4.5C3 3.1 5.2 2 8 2s5 1.1 5 2.5S10.8 7 8 7 3 5.9 3 4.5zM3 4.5v7C3 12.9 5.2 14 8 14s5-1.1 5-2.5v-7M3 8c0 1.4 2.2 2.5 5 2.5s5-1.1 5-2.5' },
  schema: { label: 'Schema', d: 'M6 2.5h-.8c-.9 0-1.6.7-1.6 1.6v2.4L2 8l1.6 1.5v2.4c0 .9.7 1.6 1.6 1.6H6M10 2.5h.8c.9 0 1.6.7 1.6 1.6v2.4L14 8l-1.6 1.5v2.4c0 .9-.7 1.6-1.6 1.6H10' },
  hook: { label: 'Hook', d: 'M9.5 2.5v7a3.5 3.5 0 0 1-7 0V8.5l2 1.5' },
  store: { label: 'Store', d: 'M8 2.5 14 5.5 8 8.5 2 5.5zM2 8.5l6 3 6-3M2 11.5l6 3 6-3' },
  screen: { label: 'Screen or page', d: 'M2.5 3.5h11v9h-11zM2.5 6.5h11' },
  component: { label: 'Component', d: 'M5 4.5 1.8 8 5 11.5M11 4.5 14.2 8 11 11.5M9.3 3.5l-2.6 9' },
  config: { label: 'Config', d: 'M2 4.5h12M2 11.5h12M5.5 3v3M10.5 10v3' },
  util: { label: 'Utility', d: 'M2.5 6h11v7h-11zM6 6V4h4v2M2.5 9h11' },
  types: { label: 'Types', d: 'M3 3.5h10M8 3.5V13' },
  index: { label: 'Index (re-exports)', d: 'M5.5 4h8M5.5 8h8M5.5 12h8M2.5 4h1M2.5 8h1M2.5 12h1' },
  test: { label: 'Test', d: 'M6 2h4M7 2v4.2L3.2 12.6A1 1 0 0 0 4.1 14h7.8a1 1 0 0 0 .9-1.4L9 6.2V2M4.6 10h6.8' },
};
const kindIcon = (k) => `<svg viewBox="0 0 16 16" aria-hidden="true"><path d="${KINDS[k].d}"/></svg>`;
const kindPaths = {};
const kindPath = (k) => kindPaths[k] || (kindPaths[k] = new Path2D(KINDS[k].d));

// Guessed from the file's name and folders, the way people name them: users.routes.js,
// controllers/, useAuth.ts, Button.tsx. A file that fits none gets no icon.
function kindOf(f) {
  const b = base(f.path), lb = b.toLowerCase();
  const stem = lb.replace(/\.[mc]?[jt]sx?$/, '');
  const dirs = f.path.toLowerCase().split('/').slice(0, -1);
  const tsx = /\.[jt]sx$/.test(lb);
  const has = (w) => stem.includes(w) || dirs.includes(w) || dirs.includes(`${w}s`);
  if (f.test) return 'test';
  if (/\.d\.[mc]?ts$/.test(lb) || /(^|\.)types?$/.test(stem) || dirs.includes('types')) return 'types';
  const depth = dirs.length - (dirs[0] === 'src' ? 1 : 0);
  if (depth === 0 && /^(index|main|app|server)$/.test(stem)) return 'entry';
  if (has('route') || dirs.includes('router')) return 'route';
  if (has('controller')) return 'controller';
  if (has('middleware')) return 'middleware';
  if (has('service')) return 'service';
  if (has('model')) return 'model';
  if (has('schema') || has('validator') || stem.includes('validation') || has('dto')) return 'schema';
  if (/^use[A-Z]/.test(b) || dirs.includes('hooks')) return 'hook';
  if (has('store') || stem.includes('slice') || stem.includes('reducer')) return 'store';
  if (stem.includes('config') || stem.startsWith('.') || dirs.includes('config')) return 'config';
  if (/(Screen|Page)\b|(Screen|Page)\./.test(b) || dirs.includes('screens') || dirs.includes('pages')) return 'screen';
  if (tsx && (dirs[0] === 'app' || (dirs[0] === 'src' && dirs[1] === 'app'))) return 'screen';
  if (tsx && /^[A-Z]/.test(b)) return 'component';
  if (stem === 'index') return 'index';
  if (has('util') || has('helper') || dirs.includes('lib')) return 'util';
  return null;
}

// ---------------------------------------------------------------- theme

function setTheme(t, save) {
  theme = t;
  pal = THEMES[t];
  document.documentElement.dataset.theme = t;
  if (save) try { localStorage.setItem('kernel-theme', t); } catch (_) { /* private mode */ }
  if (m) m.groups.forEach(colorGroup);
  draw();
}
function colorGroup(g) {
  g.rgb = hslToRgb(g.hue, pal.sat, pal.light);
  g.css = rgba(g.rgb, 1);
}

// ---------------------------------------------------------------- panels

const panels = { rail: true, insp: true };
try { Object.assign(panels, JSON.parse(localStorage.getItem('kernel-panels') || '{}')); } catch (_) { /* private mode */ }

function setPanel(which, open, save = true) {
  panels[which] = open;
  const app = $('app');
  app.classList.toggle(`${which}-closed`, !open);
  const toggle = $(`${which}-toggle`);
  toggle.setAttribute('aria-expanded', String(open));
  $(`${which}-open`).hidden = open;
  if (which === 'insp') syncOverlay();
  if (save) try { localStorage.setItem('kernel-panels', JSON.stringify(panels)); } catch (_) { /* private mode */ }
  if (!open && document.activeElement === toggle) $(`${which}-open`).focus();
  if (open && document.activeElement === $(`${which}-open`)) toggle.focus();
}
// Narrow windows show the details as an overlay, only while something is selected.
function syncOverlay() { $('inspector').classList.toggle('open', !!sel && panels.insp); }

$('rail-toggle').addEventListener('click', () => setPanel('rail', false));
$('rail-open').addEventListener('click', () => setPanel('rail', true));
$('insp-toggle').addEventListener('click', () => setPanel('insp', false));
$('insp-open').addEventListener('click', () => setPanel('insp', true));
setPanel('rail', panels.rail, false);
setPanel('insp', panels.insp, false);

// ---------------------------------------------------------------- model

function build(d) {
  const n = d.files.length;
  const importers = Array.from({ length: n }, () => []);
  const imports = Array.from({ length: n }, () => []);
  const pairs = new Set();
  d.edges.forEach((e, i) => { importers[e[1]].push(i); imports[e[0]].push(i); pairs.add(e[0] * n + e[1]); });

  // Group files by folder, folding folders of one or two files into their parent.
  let key = d.files.map((f) => { const i = f.path.lastIndexOf('/'); return i < 0 ? '.' : f.path.slice(0, i); });
  for (let round = 0; round < 12; round++) {
    const count = new Map();
    key.forEach((k) => count.set(k, (count.get(k) || 0) + 1));
    let changed = false;
    key = key.map((k) => {
      if (k === '.' || count.get(k) >= 3) return k;
      changed = true;
      const i = k.lastIndexOf('/');
      return i < 0 ? '.' : k.slice(0, i);
    });
    if (!changed) break;
  }
  const names = [...new Set(key)].sort();
  const gi = new Map(names.map((g, i) => [g, i]));
  const groups = names.map((name, i) => ({ name, members: [], x: 0, y: 0, r: 0, hue: HUES[i % HUES.length] + Math.floor(i / HUES.length) * 9 }));
  const nodeGroup = new Int32Array(n);
  key.forEach((k, i) => { nodeGroup[i] = gi.get(k); groups[nodeGroup[i]].members.push(i); });

  const indeg = importers.map((a) => a.length);
  const r = new Float32Array(n);
  indeg.forEach((c, i) => { r[i] = Math.min(11, 3.2 + Math.sqrt(c) * 1.15); });
  for (const g of groups) {
    g.members.sort((a, b) => indeg[b] - indeg[a] || (d.files[a].path < d.files[b].path ? -1 : 1));
    g.r = SPACING * 0.95 * Math.sqrt(g.members.length) + 18;
    colorGroup(g);
  }
  layoutGroups(groups, d.edges, nodeGroup);

  const x = new Float32Array(n), y = new Float32Array(n);
  for (const g of groups) {
    g.members.forEach((idx, i) => {
      const a = i * 2.399963;
      const rr = SPACING * 0.95 * Math.sqrt(i + 0.35);
      x[idx] = g.x + Math.cos(a) * rr;
      y[idx] = g.y + Math.sin(a) * rr;
    });
  }

  const cycleOf = new Int32Array(n).fill(-1);
  d.cycles.forEach((c, ci) => c.forEach((i) => { cycleOf[i] = ci; }));
  const co = Array.from({ length: n }, () => []);
  for (const [a, b, together, commits] of d.co_changes) {
    co[a].push({ other: b, together, commits, linked: pairs.has(a * n + b) || pairs.has(b * n + a) });
  }
  co.forEach((list) => list.sort((p, q) => q.together / q.commits - p.together / p.commits || q.together - p.together));

  const index = new Map(d.files.map((f, i) => [f.path, i]));
  const kind = d.files.map(kindOf);
  const changed = new Set(d.changes ? d.changes.files : []);
  return { n, importers, imports, groups, nodeGroup, x, y, r, indeg, cycleOf, co, index, changed, kind };
}

function layoutGroups(groups, edges, nodeGroup) {
  const k = groups.length;
  const avg = groups.reduce((s, g) => s + g.r, 0) / Math.max(1, k);
  [...groups.keys()]
    .sort((a, b) => groups[b].members.length - groups[a].members.length || a - b)
    .forEach((g, j) => {
      const a = j * 2.399963, rr = avg * 2.1 * Math.sqrt(j);
      groups[g].x = Math.cos(a) * rr;
      groups[g].y = Math.sin(a) * rr;
    });
  const weight = new Map();
  for (const e of edges) {
    const a = nodeGroup[e[0]], b = nodeGroup[e[1]];
    if (a === b) continue;
    const key = a < b ? a * k + b : b * k + a;
    weight.set(key, (weight.get(key) || 0) + 1);
  }
  const links = [...weight].map(([key, w]) => [Math.floor(key / k), key % k, Math.log2(1 + w)]);
  const iterations = k > 300 ? 140 : k > 120 ? 240 : 360;
  const pad = 26;
  for (let it = 0; it < iterations; it++) {
    const cool = 1 - it / iterations;
    for (const [a, b, w] of links) {
      const A = groups[a], B = groups[b];
      const dx = B.x - A.x, dy = B.y - A.y, dist = Math.hypot(dx, dy) || 1;
      const pull = (dist - (A.r + B.r + pad * 2)) * 0.012 * w * cool;
      const fx = (dx / dist) * pull, fy = (dy / dist) * pull;
      const wa = B.r / (A.r + B.r), wb = A.r / (A.r + B.r);
      A.x += fx * wa; A.y += fy * wa; B.x -= fx * wb; B.y -= fy * wb;
    }
    for (const g of groups) { g.x *= 1 - 0.01 * cool; g.y *= 1 - 0.01 * cool; }
    separate(groups, pad);
  }
  for (let pass = 0; pass < 80 && separate(groups, pad); pass++);
}

function separate(groups, pad) {
  let moved = false;
  for (let i = 0; i < groups.length; i++) {
    const A = groups[i];
    for (let j = i + 1; j < groups.length; j++) {
      const B = groups[j];
      let dx = B.x - A.x, dy = B.y - A.y;
      const min = A.r + B.r + pad;
      if (Math.abs(dx) > min || Math.abs(dy) > min) continue;
      let dist = Math.hypot(dx, dy);
      if (dist >= min) continue;
      if (dist < 1e-3) { dx = 1; dy = 0; dist = 1; }
      const push = (min - dist) / 2;
      const wa = B.r / (A.r + B.r), wb = A.r / (A.r + B.r);
      A.x -= (dx / dist) * push * 2 * wa; A.y -= (dy / dist) * push * 2 * wa;
      B.x += (dx / dist) * push * 2 * wb; B.y += (dy / dist) * push * 2 * wb;
      moved = true;
    }
  }
  return moved;
}

// ---------------------------------------------------------------- impact

function walk(sources) {
  const dist = new Int32Array(m.n).fill(-1), parent = new Int32Array(m.n).fill(-1);
  const queue = [];
  for (const s of sources) if (dist[s] < 0) { dist[s] = 0; queue.push(s); }
  for (let q = 0; q < queue.length; q++) {
    const v = queue[q];
    for (const ei of m.importers[v]) {
      const u = data.edges[ei][0];
      if (dist[u] < 0) { dist[u] = dist[v] + 1; parent[u] = v; queue.push(u); }
    }
  }
  return { dist, parent };
}

function summarize(dist, sources) {
  let affected = 0, maxD = 0;
  const tests = [];
  for (let i = 0; i < m.n; i++) {
    if (dist[i] > 0) { affected++; maxD = Math.max(maxD, dist[i]); }
    if (dist[i] >= 0 && data.files[i].test) tests.push(i);
  }
  const named = data.project.named_tests;
  const runnable = tests.filter((i) => !named || isRunnable(data.files[i].path));
  const helpers = tests.filter((i) => named && !isRunnable(data.files[i].path));
  return { affected, maxD, runnable, helpers, sources };
}

function select(next, opts = {}) {
  sel = next;
  if (sel) {
    sel.t0 = reduceMotion || opts.instant ? -1e9 : performance.now();
    Object.assign(sel, summarize(sel.dist, sel.sources));
  }
  renderInspector();
  renderChanges();
  syncOverlay();
  if (sel && opts.focus) focusOn(sel.sources);
  draw();
}

function selectFile(i, opts) {
  const { dist, parent } = walk([i]);
  select({ kind: 'file', sources: [i], dist, parent }, opts);
}

function selectChanges(opts) {
  if (!data.changes || !data.changes.files.length) { select(null); return; }
  const sources = data.changes.files.slice();
  const { dist, parent } = walk(sources);
  select({ kind: 'changes', sources, dist, parent }, opts);
}

async function selectSymbol(i, name) {
  const file = data.files[i].path;
  if (!LIVE) {
    selectFile(i, { focus: true });
    sel.staticSymbol = name;
    renderInspector();
    return;
  }
  setStatus('busy', `Tracing ${name}`);
  try {
    const res = await fetch(`/api/impact?targets=${encodeURIComponent(`${file}#${name}`)}`, { cache: 'no-store' });
    const report = await res.json();
    if (!res.ok) throw new Error(report.error || 'failed');
    const dist = new Int32Array(m.n).fill(-1), parent = new Int32Array(m.n).fill(-1);
    dist[i] = 0;
    for (const h of report.affected) {
      const at = m.index.get(h.path);
      if (at === undefined) continue;
      dist[at] = h.distance;
      const via = m.index.get(h.via[0]);
      parent[at] = via === undefined ? i : via;
    }
    select({ kind: 'symbol', sources: [i], dist, parent, symbol: name, uses: report.symbol_uses || [] });
  } catch (err) {
    setStatus('lost', `Couldn't trace ${name}: ${err.message}`);
    return;
  }
  setStatus('live', liveLabel());
}

// ---------------------------------------------------------------- view

function bounds(indices) {
  let x0 = Infinity, y0 = Infinity, x1 = -Infinity, y1 = -Infinity;
  if (!indices) {
    for (const g of m.groups) { x0 = Math.min(x0, g.x - g.r); y0 = Math.min(y0, g.y - g.r); x1 = Math.max(x1, g.x + g.r); y1 = Math.max(y1, g.y + g.r); }
  } else {
    for (const i of indices) { x0 = Math.min(x0, m.x[i]); y0 = Math.min(y0, m.y[i]); x1 = Math.max(x1, m.x[i]); y1 = Math.max(y1, m.y[i]); }
  }
  return { x0, y0, x1, y1 };
}

function frameTo(b, maxK, animate = true) {
  if (!isFinite(b.x0) || !W) return;
  const bw = Math.max(80, b.x1 - b.x0), bh = Math.max(80, b.y1 - b.y0);
  const panel = $('inspector');
  const covered = sel && panels.insp && getComputedStyle(panel).position === 'fixed' ? panel.offsetWidth + 24 : 0;
  const room = W - covered;
  const k = Math.min(maxK, Math.max(0.05, Math.min((room - 120) / bw, (H - 120) / bh)));
  const target = { k, x: -((b.x0 + b.x1) / 2) * k - covered / 2, y: -((b.y0 + b.y1) / 2) * k };
  if (!animate || reduceMotion) { Object.assign(view, target); draw(); return; }
  viewAnim = { from: { ...view }, to: target, t0: performance.now(), dur: 420 };
  draw();
}
const fit = (animate) => frameTo(bounds(null), 2.2, animate);
function focusOn(indices) {
  const lit = [];
  if (sel) for (let i = 0; i < m.n; i++) if (sel.dist[i] >= 0 && sel.dist[i] <= 1) lit.push(i);
  frameTo(bounds(lit.length > 1 ? lit : indices), 1.8);
}

function zoomAt(factor, sx = W / 2, sy = H / 2) {
  viewAnim = null;
  const k = Math.min(8, Math.max(0.05, view.k * factor));
  const wx = (sx - W / 2 - view.x) / view.k, wy = (sy - H / 2 - view.y) / view.k;
  view.k = k;
  view.x = sx - W / 2 - wx * k;
  view.y = sy - H / 2 - wy * k;
  draw();
}

// ---------------------------------------------------------------- drawing

let raf = 0, idleTimer = 0;
function draw() { if (!raf) raf = requestAnimationFrame(frame); }

function frame(now) {
  raf = 0;
  if (viewAnim) {
    const t = Math.min(1, (now - viewAnim.t0) / viewAnim.dur);
    const e = 1 - Math.pow(1 - t, 4);
    const { from, to } = viewAnim;
    const k = from.k * Math.pow(to.k / from.k, e);
    view.k = k;
    view.x = from.x + (to.x - from.x) * e;
    view.y = from.y + (to.y - from.y) * e;
    if (t >= 1) viewAnim = null;
  }
  render(now);
  const rippling = sel && now - sel.t0 < hopMs() * (sel.maxD + 1) + 500;
  for (const [i, t] of flares) if (now - t > 1600) flares.delete(i);
  if (viewAnim || rippling || flares.size) draw();
  else if (!reduceMotion && m && m.changed.size && !document.hidden) {
    clearTimeout(idleTimer);
    idleTimer = setTimeout(draw, 60);
  }
}

const hopMs = () => (sel ? Math.min(130, 1500 / Math.max(1, sel.maxD)) : 130);
function reveal(i, now) {
  if (!sel || sel.dist[i] < 0) return 0;
  return Math.max(0, Math.min(1, (now - sel.t0 - sel.dist[i] * hopMs()) / 360));
}
function litColor(i) {
  if (sel.dist[i] === 0) return pal.accent;
  return rampAt(sel.maxD <= 1 ? 0 : (sel.dist[i] - 1) / (sel.maxD - 1));
}
const visible = (i) => filters.tests || !data.files[i].test;

function curve(ax, ay, bx, by) {
  const mx = (ax + bx) / 2, my = (ay + by) / 2;
  const dx = bx - ax, dy = by - ay;
  ctx.moveTo(ax, ay);
  ctx.quadraticCurveTo(mx - dy * 0.12, my + dx * 0.12, bx, by);
}

function render(now) {
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, W, H);
  if (!m || !m.n) return;
  const k = view.k;
  ctx.setTransform(dpr * k, 0, 0, dpr * k, dpr * (W / 2 + view.x), dpr * (H / 2 + view.y));
  const vx0 = (-W / 2 - view.x) / k - 40, vx1 = (W / 2 - view.x) / k + 40;
  const vy0 = (-H / 2 - view.y) / k - 40, vy1 = (H / 2 - view.y) / k + 40;
  const onScreen = (i) => m.x[i] > vx0 && m.x[i] < vx1 && m.y[i] > vy0 && m.y[i] < vy1;
  const breath = reduceMotion ? 0.6 : 0.45 + 0.35 * Math.sin(now / 520);

  const litGroup = new Set();
  if (sel) for (let i = 0; i < m.n; i++) if (sel.dist[i] >= 0) litGroup.add(m.nodeGroup[i]);
  for (let g = 0; g < m.groups.length; g++) {
    const G = m.groups[g];
    if (G.x + G.r * 1.4 < vx0 || G.x - G.r * 1.4 > vx1 || G.y + G.r * 1.4 < vy0 || G.y - G.r * 1.4 > vy1) continue;
    const a = pal.cloud * (sel && !litGroup.has(g) ? 0.45 : 1);
    const grad = ctx.createRadialGradient(G.x, G.y, G.r * 0.15, G.x, G.y, G.r * 1.35);
    grad.addColorStop(0, rgba(G.rgb, a));
    grad.addColorStop(0.7, rgba(G.rgb, a * 0.45));
    grad.addColorStop(1, rgba(G.rgb, 0));
    ctx.fillStyle = grad;
    ctx.beginPath();
    ctx.arc(G.x, G.y, G.r * 1.35, 0, Math.PI * 2);
    ctx.fill();
  }

  const edges = data.edges;
  ctx.lineWidth = 1 / k;
  ctx.strokeStyle = rgba(pal.edge, sel || hlKind ? pal.edgeAlpha * 0.35 : pal.edgeAlpha);
  ctx.beginPath();
  for (let e = 0; e < edges.length; e++) {
    const [a, b, , typeOnly] = edges[e];
    if ((typeOnly && !filters.types) || !visible(a) || !visible(b)) continue;
    if (!onScreen(a) && !onScreen(b)) continue;
    curve(m.x[a], m.y[a], m.x[b], m.y[b]);
  }
  ctx.stroke();

  if (filters.cycles && data.cycles.length) {
    ctx.strokeStyle = rgba(pal.coral, 0.85);
    ctx.lineWidth = 1.5 / k;
    ctx.beginPath();
    for (const [a, b] of edges) {
      if (m.cycleOf[a] >= 0 && m.cycleOf[a] === m.cycleOf[b] && visible(a) && visible(b)) curve(m.x[a], m.y[a], m.x[b], m.y[b]);
    }
    ctx.stroke();
  }

  if (filters.cochange && data.co_changes.length) {
    ctx.setLineDash([4 / k, 4 / k]);
    ctx.lineWidth = 1.3 / k;
    const focus = sel ? new Set(sel.sources) : null;
    ctx.strokeStyle = rgba(pal.warn, focus ? 0.85 : 0.5);
    ctx.beginPath();
    for (let a = 0; a < m.n; a++) {
      for (const c of m.co[a]) {
        if (c.linked || (focus ? !focus.has(a) : a > c.other)) continue;
        if (!visible(a) || !visible(c.other)) continue;
        ctx.moveTo(m.x[a], m.y[a]);
        ctx.lineTo(m.x[c.other], m.y[c.other]);
      }
    }
    ctx.stroke();
    ctx.setLineDash([]);
  }

  // The ripple: each affected file lights up one step after the file it imports.
  if (sel) {
    ctx.lineWidth = 1.4 / k;
    for (let i = 0; i < m.n; i++) {
      const p = sel.parent[i];
      if (p < 0 || !visible(i)) continue;
      const t = reveal(i, now);
      if (t <= 0) continue;
      ctx.strokeStyle = rgba(litColor(i), 0.85 * t);
      ctx.beginPath();
      curve(m.x[p], m.y[p], m.x[i], m.y[i]);
      ctx.stroke();
    }
  }

  // Only the starting file gets a soft glow; the rest of the ripple is told by colour.
  if (sel) {
    for (const i of sel.sources) {
      if (!visible(i) || !onScreen(i)) continue;
      const t = reveal(i, now), rad = m.r[i] * 4.5;
      const grad = ctx.createRadialGradient(m.x[i], m.y[i], 0, m.x[i], m.y[i], rad);
      grad.addColorStop(0, rgba(pal.accent, 0.28 * t));
      grad.addColorStop(1, rgba(pal.accent, 0));
      ctx.fillStyle = grad;
      ctx.beginPath();
      ctx.arc(m.x[i], m.y[i], rad, 0, Math.PI * 2);
      ctx.fill();
    }
  }

  for (let i = 0; i < m.n; i++) {
    if (!visible(i) || !onScreen(i)) continue;
    const g = m.groups[m.nodeGroup[i]];
    const t = sel ? reveal(i, now) : 0;
    const lit = sel && sel.dist[i] >= 0;
    let color = g.rgb, alpha = 1;
    if (sel && !lit) alpha = pal.dim;
    else if (lit && sel.dist[i] > 0) color = mix(g.rgb, litColor(i), t);
    else if (!sel && hlKind && m.kind[i] !== hlKind) alpha = pal.dim;
    const r = m.r[i] * 0.86;
    const kind = m.kind[i];
    const iconMin = hlKind && kind === hlKind ? 9 : 13;
    ctx.globalAlpha = alpha;
    if (lit && sel.dist[i] === 0) {
      ctx.fillStyle = rgba(pal.accent, 1);
      ctx.fillRect(m.x[i] - r * 1.15, m.y[i] - r * 1.15, r * 2.3, r * 2.3);
      if (kind && r * 2.3 * k >= iconMin) drawKind(kind, m.x[i], m.y[i], r * 1.65, pal.iconInk);
    } else if (data.files[i].test) {
      const w = Math.max(1.4, r * 0.4);
      ctx.fillStyle = pal.ground;
      ctx.fillRect(m.x[i] - r, m.y[i] - r, r * 2, r * 2);
      ctx.lineWidth = w;
      ctx.strokeStyle = rgba(color, 1);
      ctx.strokeRect(m.x[i] - r + w / 2, m.y[i] - r + w / 2, r * 2 - w, r * 2 - w);
      const inner = (r - w) * 2;
      if (inner * k >= iconMin * 0.75) drawKind('test', m.x[i], m.y[i], inner * 0.82, rgba(color, 1));
    } else {
      ctx.fillStyle = rgba(color, 1);
      ctx.fillRect(m.x[i] - r, m.y[i] - r, r * 2, r * 2);
      if (kind && r * 2 * k >= iconMin) drawKind(kind, m.x[i], m.y[i], r * 1.45, pal.iconInk);
    }
    if (m.changed.has(i)) {
      const o = r * 1.15 + 3.5 / Math.sqrt(k);
      ctx.globalAlpha = Math.max(alpha, 0.5) * breath;
      ctx.lineWidth = 1.5 / k;
      ctx.strokeStyle = rgba(pal.accent, 1);
      ctx.strokeRect(m.x[i] - o, m.y[i] - o, o * 2, o * 2);
    }
    ctx.globalAlpha = 1;
  }

  for (const [i, t0] of flares) {
    const t = (now - t0) / 1600;
    if (t < 0 || t > 1) continue;
    const o = m.r[i] + (8 + 40 * (1 - Math.pow(1 - t, 3))) / k;
    ctx.globalAlpha = 1 - t;
    ctx.lineWidth = 1.5 / k;
    ctx.strokeStyle = rgba(pal.accent, 1);
    ctx.strokeRect(m.x[i] - o, m.y[i] - o, o * 2, o * 2);
    ctx.globalAlpha = 1;
  }

  if (hover >= 0 && visible(hover)) {
    const o = m.r[hover] + 3 / k;
    ctx.lineWidth = 1.5 / k;
    ctx.strokeStyle = pal.text;
    ctx.strokeRect(m.x[hover] - o, m.y[hover] - o, o * 2, o * 2);
  }

  drawLabels(now, onScreen);
}

function drawKind(kind, x, y, size, color) {
  const k = view.k;
  const screenWidth = Math.min(1.7, Math.max(1, (size * k) / 9));
  ctx.save();
  ctx.translate(x - size / 2, y - size / 2);
  ctx.scale(size / 16, size / 16);
  ctx.lineWidth = (screenWidth * 16) / (size * k);
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  ctx.strokeStyle = color;
  ctx.stroke(kindPath(kind));
  ctx.restore();
}

function mix(a, b, t) { return [0, 1, 2].map((i) => Math.round(a[i] + (b[i] - a[i]) * t)); }

function drawLabels(now, onScreen) {
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  const k = view.k;
  const sx = (i) => W / 2 + view.x + m.x[i] * k;
  const sy = (i) => H / 2 + view.y + m.y[i] * k;
  const taken = [];
  const free = (x0, y0, x1, y1) => !taken.some((b) => x0 < b[2] && x1 > b[0] && y0 < b[3] && y1 > b[1]);

  ctx.textBaseline = 'middle';
  ctx.lineJoin = 'round';

  {
    ctx.font = '700 11px "Kernel Mono", monospace';
    for (const g of m.groups) {
      const rs = g.r * k;
      if (rs < 34) continue;
      const x = W / 2 + view.x + g.x * k, y = H / 2 + view.y + (g.y - g.r * 1.12) * k - 6;
      if (x < -200 || x > W + 200 || y < -20 || y > H + 20) continue;
      const label = g.name === '.' ? '(root)' : g.name.length > 34 ? `…${g.name.slice(-33)}` : g.name;
      const w = ctx.measureText(label).width;
      if (!free(x - w / 2 - 4, y - 8, x + w / 2 + 4, y + 8)) continue;
      taken.push([x - w / 2 - 4, y - 8, x + w / 2 + 4, y + 8]);
      ctx.textAlign = 'center';
      ctx.lineWidth = 4;
      ctx.strokeStyle = pal.halo;
      ctx.strokeText(label, x, y);
      ctx.fillStyle = rgba(g.rgb, sel ? 0.6 : 0.95);
      ctx.fillText(label, x, y);
    }
  }

  const want = [];
  if (hover >= 0) want.push(hover);
  if (sel) for (const s of sel.sources) want.push(s);
  for (const i of m.changed) want.push(i);
  if (hlKind && !sel) for (let i = 0; i < m.n; i++) if (m.kind[i] === hlKind) want.push(i);
  if (sel) {
    const near = [];
    for (let i = 0; i < m.n; i++) if (sel.dist[i] > 0 && reveal(i, now) > 0.5) near.push(i);
    near.sort((a, b) => sel.dist[a] - sel.dist[b] || m.indeg[b] - m.indeg[a]);
    want.push(...near.slice(0, k > 1.2 ? 400 : 60));
  }
  const byWeight = [];
  if (k > 0.75) for (let i = 0; i < m.n; i++) { if (onScreen(i)) byWeight.push(i); }
  else if (k > 0.45) for (let i = 0; i < m.n; i++) { if (m.indeg[i] >= 4 && onScreen(i)) byWeight.push(i); }
  byWeight.sort((a, b) => m.indeg[b] - m.indeg[a]);
  want.push(...byWeight.slice(0, 600));

  ctx.textAlign = 'left';
  const seen = new Set();
  for (const i of want) {
    if (seen.has(i) || !visible(i) || !onScreen(i)) continue;
    seen.add(i);
    const strong = i === hover || (sel && sel.dist[i] === 0) || m.changed.has(i);
    ctx.font = `${strong ? 700 : 400} ${strong ? 12 : 11}px "Kernel Mono", monospace`;
    const label = base(data.files[i].path);
    const w = ctx.measureText(label).width;
    const x = sx(i) + m.r[i] * k + 6, y = sy(i);
    if (!free(x - 2, y - 8, x + w + 2, y + 8) && i !== hover) continue;
    taken.push([x - 2, y - 8, x + w + 2, y + 8]);
    ctx.lineWidth = 4;
    ctx.strokeStyle = pal.halo;
    ctx.strokeText(label, x, y);
    ctx.fillStyle = sel && sel.dist[i] < 0 && i !== hover ? pal.muted : pal.text;
    ctx.fillText(label, x, y);
  }
}

// ---------------------------------------------------------------- pointer

function nodeAt(px, py) {
  if (!m) return -1;
  const wx = (px - W / 2 - view.x) / view.k, wy = (py - H / 2 - view.y) / view.k;
  let best = -1, bestD = Infinity;
  const slack = 5 / view.k;
  for (let i = 0; i < m.n; i++) {
    if (!visible(i)) continue;
    const d = Math.hypot(m.x[i] - wx, m.y[i] - wy);
    if (d < m.r[i] + slack && d < bestD) { best = i; bestD = d; }
  }
  return best;
}

let drag = null;
canvas.addEventListener('pointerdown', (e) => {
  canvas.setPointerCapture(e.pointerId);
  drag = { x: e.clientX, y: e.clientY, vx: view.x, vy: view.y, moved: false };
  viewAnim = null;
});
canvas.addEventListener('pointermove', (e) => {
  const rect = canvas.getBoundingClientRect();
  const px = e.clientX - rect.left, py = e.clientY - rect.top;
  if (drag) {
    const dx = e.clientX - drag.x, dy = e.clientY - drag.y;
    if (Math.abs(dx) + Math.abs(dy) > 4) drag.moved = true;
    if (drag.moved) {
      canvas.classList.add('dragging');
      view.x = drag.vx + dx;
      view.y = drag.vy + dy;
      hideTooltip();
      draw();
      return;
    }
  }
  const i = nodeAt(px, py);
  if (i !== hover) { hover = i; draw(); }
  canvas.classList.toggle('pointing', i >= 0);
  if (i >= 0) showTooltip(i, px, py); else hideTooltip();
});
canvas.addEventListener('pointerup', (e) => {
  canvas.classList.remove('dragging');
  if (drag && !drag.moved) {
    const rect = canvas.getBoundingClientRect();
    const i = nodeAt(e.clientX - rect.left, e.clientY - rect.top);
    if (i >= 0) selectFile(i); else if (sel) select(null);
  }
  drag = null;
});
canvas.addEventListener('pointerleave', () => { if (hover >= 0) { hover = -1; draw(); } hideTooltip(); });
canvas.addEventListener('dblclick', (e) => { if (nodeAt(e.offsetX, e.offsetY) < 0) fit(true); });
canvas.addEventListener('wheel', (e) => {
  e.preventDefault();
  const rect = canvas.getBoundingClientRect();
  const scale = e.deltaMode === 1 ? 0.05 : 0.0018;
  zoomAt(Math.exp(-e.deltaY * scale * (e.ctrlKey ? 2.2 : 1)), e.clientX - rect.left, e.clientY - rect.top);
}, { passive: false });
$('zoom-in').addEventListener('click', () => zoomAt(1.4));
$('zoom-out').addEventListener('click', () => zoomAt(1 / 1.4));
$('zoom-fit').addEventListener('click', () => fit(true));

function showTooltip(i, px, py) {
  const f = data.files[i];
  const tip = $('tooltip');
  const tags = [
    m.changed.has(i) ? '<span class="tag changed">changed</span>' : '',
    f.test ? '<span class="tag test">test</span>' : '',
    m.cycleOf[i] >= 0 ? '<span class="tag cycle">in a cycle</span>' : '',
  ].join('');
  let sub = `${m.kind[i] ? `${KINDS[m.kind[i]].label} · ` : ''}imported by ${m.indeg[i]} · imports ${m.imports[i].length}`;
  if (sel && sel.dist[i] > 0) sub = `${plural(sel.dist[i], 'step')} from the change · ${sub}`;
  tip.innerHTML = `<div class="t-path">${esc(f.path)}${tags}</div><div class="t-sub">${sub}</div>`;
  tip.hidden = false;
  const tw = tip.offsetWidth, th = tip.offsetHeight;
  tip.style.left = `${Math.min(px + 16, W - tw - 12)}px`;
  tip.style.top = `${py + 18 + th > H ? py - th - 12 : py + 18}px`;
}
function hideTooltip() { $('tooltip').hidden = true; }

// ---------------------------------------------------------------- rail

function setTab(next) {
  tab = next;
  for (const [t, panel] of [['changes', 'panel-changes'], ['explore', 'panel-explore']]) {
    $(`tab-${t}`).setAttribute('aria-selected', String(t === next));
    $(panel).hidden = t !== next;
  }
}
$('tab-changes').addEventListener('click', () => { setTab('changes'); selectChanges({ focus: true }); });
$('tab-explore').addEventListener('click', () => setTab('explore'));

function fileRow(i, meta = '', color = null, current = false) {
  const f = data.files[i];
  const c = color || m.groups[m.nodeGroup[i]].css;
  const ring = f.test ? ' ring' : '';
  return `<li><button class="file-row" type="button" data-file="${i}"${current ? ' aria-current="true"' : ''}>`
    + `<span class="swatch${ring}" style="background:${c};color:${c}"></span>`
    + `<span class="path"><bdi>${esc(f.path)}</bdi></span>${meta ? `<span class="meta">${esc(meta)}</span>` : ''}</button></li>`;
}

function renderChanges() {
  const el = $('panel-changes');
  const c = data.changes;
  if (!c) {
    el.innerHTML = `<p class="note">This project isn't in a git repository, so there are no changes to follow.</p>
      <p class="note">Click any file on the map to see what depends on it.</p>`;
    return;
  }
  if (!c.files.length) {
    el.innerHTML = `<p class="note"><strong>No uncommitted changes.</strong></p>
      <p class="note">${LIVE ? 'When you or an AI agent edit a file, it lights up here and on the map.' : 'Nothing was changed when this snapshot was made.'}</p>
      ${c.skipped ? `<p class="note">${c.skipped === 1 ? '1 other changed file isn\'t' : `${c.skipped} other changed files aren't`} JavaScript or TypeScript.</p>` : ''}`;
    return;
  }
  const { dist } = walk(c.files);
  const s = summarize(dist, c.files);
  const showing = sel && sel.kind === 'changes';
  el.innerHTML = `
    <div class="flow" aria-label="Your changes">
      <div class="f-changed"><b>${c.files.length}</b><span>changed</span></div>
      <div class="f-affected"><b>${s.affected}</b><span>affected</span></div>
      <div class="f-tests"><b>${s.runnable.length}</b><span>${s.runnable.length === 1 ? 'test' : 'tests'}</span></div>
    </div>
    <h2 class="block-title">Changed since ${esc(c.against)}</h2>
    <ul class="file-list">${c.files.map((i) => fileRow(i, '', null, sel && sel.kind === 'file' && sel.sources[0] === i)).join('')}</ul>
    ${c.deleted.length ? `<p class="note">Deleted: ${c.deleted.map(esc).join(', ')}</p>` : ''}
    ${c.skipped ? `<p class="note">${c.skipped === 1 ? '1 other changed file isn\'t' : `${c.skipped} other changed files aren't`} JavaScript or TypeScript.</p>` : ''}
    ${showing ? '' : '<p class="note"><button class="link-button" type="button" id="all-changes">Show the ripple of all changes</button></p>'}`;
  const all = $('all-changes');
  if (all) all.addEventListener('click', () => selectChanges({ focus: true }));
}

function renderKinds() {
  const counts = new Map();
  m.kind.forEach((k) => { if (k) counts.set(k, (counts.get(k) || 0) + 1); });
  const order = Object.keys(KINDS).filter((k) => counts.has(k)).sort((a, b) => counts.get(b) - counts.get(a));
  $('kinds').hidden = !order.length;
  $('kinds-list').innerHTML = order.map((k) => `<li tabindex="0" data-kind="${k}"><span class="kind-icon">${kindIcon(k)}</span>${esc(KINDS[k].label)}<span class="count">${counts.get(k)}</span></li>`).join('');
  if (hlKind && !counts.has(hlKind)) hlKind = null;
}
function highlightKind(k) { if (hlKind !== k) { hlKind = k; draw(); } }
for (const type of ['mouseover', 'focusin']) {
  $('kinds-list').addEventListener(type, (e) => { const li = e.target.closest('[data-kind]'); if (li) highlightKind(li.dataset.kind); });
}
$('kinds-list').addEventListener('mouseleave', () => highlightKind(null));
$('kinds-list').addEventListener('focusout', () => highlightKind(null));

function renderExplore() {
  const el = $('panel-explore');
  const tests = data.files.filter((f) => f.test).length;
  const folders = [...m.groups].sort((a, b) => b.members.length - a.members.length);
  el.innerHTML = `
    <dl class="stats">
      <div><dt>Files</dt><dd>${m.n.toLocaleString()}</dd></div>
      <div><dt>Imports</dt><dd>${data.edges.length.toLocaleString()}</dd></div>
      <div><dt>Tests</dt><dd>${tests.toLocaleString()}</dd></div>
      <div><dt>Folders</dt><dd>${m.groups.length.toLocaleString()}</dd></div>
      <div><dt>Cycles</dt><dd>${data.cycles.length}</dd></div>
      <div><dt>Not followed</dt><dd>${data.unresolved.length}</dd></div>
    </dl>
    <h2 class="block-title">Folders</h2>
    <ul class="file-list">${folders.map((g) => `<li><button class="file-row" type="button" data-group="${m.groups.indexOf(g)}">`
      + `<span class="swatch" style="background:${g.css}"></span><span class="path"><bdi>${esc(g.name === '.' ? '(root)' : `${g.name}/`)}</bdi></span>`
      + `<span class="meta">${g.members.length}</span></button></li>`).join('')}</ul>
    ${data.cycles.length ? `<h2 class="block-title" style="margin-top:16px">Import cycles</h2>
      <ul class="file-list">${data.cycles.map((c, ci) => `<li><button class="file-row" type="button" data-cycle="${ci}">`
        + `<span class="swatch" style="background:var(--coral)"></span><span class="path"><bdi>${esc(c.map((i) => base(data.files[i].path)).join(' → '))}</bdi></span>`
        + `<span class="meta">${c.length}</span></button></li>`).join('')}</ul>` : ''}`;
}

document.addEventListener('click', (e) => {
  const row = e.target.closest('[data-file],[data-group],[data-cycle],[data-symbol],[data-more]');
  if (!row) return;
  if (row.dataset.file !== undefined) selectFile(Number(row.dataset.file), { focus: true });
  else if (row.dataset.group !== undefined) frameTo(bounds(m.groups[Number(row.dataset.group)].members), 2.4);
  else if (row.dataset.cycle !== undefined) {
    const c = data.cycles[Number(row.dataset.cycle)];
    selectFile(c[0]);
    frameTo(bounds(c), 2.4);
  } else if (row.dataset.symbol !== undefined) selectSymbol(Number(row.dataset.file2), row.dataset.symbol);
  else if (row.dataset.more !== undefined) { expanded.add(row.dataset.more); renderInspector(); }
});

for (const [id, key] of [['f-tests', 'tests'], ['f-types', 'types'], ['f-cochange', 'cochange'], ['f-cycles', 'cycles']]) {
  $(id).addEventListener('change', (e) => { filters[key] = e.target.checked; draw(); });
}

// ---------------------------------------------------------------- inspector

const expanded = new Set();

function edgeTo(i, parent) {
  for (const ei of m.imports[i]) if (data.edges[ei][1] === parent) return data.edges[ei];
  return null;
}

function testSection() {
  const run = sel.runnable.map((i) => data.files[i].path);
  if (!run.length && !sel.helpers.length) {
    return `<section class="insp-section"><h3>Tests to run</h3><p class="note">No test file reaches ${sel.kind === 'changes' ? 'these changes' : 'this'}.</p></section>`;
  }
  const prefix = data.project.test_prefix;
  const cmd = prefix && run.length ? `${prefix} ${run.map(shellQuote).join(' ')}` : null;
  return `<section class="insp-section"><h3>Tests to run <span>${run.length}</span></h3>
    ${cmd ? `<div class="command"><code id="cmd">${esc(cmd)}</code>
      <div class="command-bar"><span>From the project root</span><button class="button" type="button" id="copy-cmd">${icon.copy}<span>Copy command</span></button></div></div>`
      : `<p class="note">Kernel couldn't tell which test runner this project uses, so there's no command.</p>`}
    <ul class="file-list" style="margin-top:8px">${sel.runnable.map((i) => fileRow(i)).join('')}</ul>
    ${sel.helpers.length ? `<p class="note">Test helpers that also reach it (not run on their own): ${sel.helpers.map((i) => esc(base(data.files[i].path))).join(', ')}</p>` : ''}
  </section>`;
}

function affectedSection() {
  if (!sel.affected) return '';
  const hops = new Map();
  for (let i = 0; i < m.n; i++) if (sel.dist[i] > 0) { if (!hops.has(sel.dist[i])) hops.set(sel.dist[i], []); hops.get(sel.dist[i]).push(i); }
  const parts = [...hops.keys()].sort((a, b) => a - b).map((d) => {
    const list = hops.get(d).sort((a, b) => (data.files[a].path < data.files[b].path ? -1 : 1));
    const key = `hop-${d}`;
    const shown = expanded.has(key) ? list : list.slice(0, 40);
    const c = rgba(rampAt(sel.maxD <= 1 ? 0 : (d - 1) / (sel.maxD - 1)), 1);
    const rows = shown.map((i) => {
      const e = edgeTo(i, sel.parent[i]);
      const meta = e ? `${KIND[e[2]]} · line ${e[4]}` : '';
      return fileRow(i, meta, c);
    }).join('');
    return `<div class="hop"><div class="hop-head"><i style="background:${c}"></i>${d === 1 ? '1 step away' : `${d} steps away`} · ${list.length}</div>
      <ul class="file-list">${rows}</ul>
      ${list.length > shown.length ? `<button class="link-button" type="button" data-more="${key}">Show ${list.length - shown.length} more</button>` : ''}</div>`;
  }).join('');
  return `<section class="insp-section"><h3>Affected files <span>${sel.affected}</span></h3>${parts}</section>`;
}

function fileDetails(i) {
  const f = data.files[i];
  let html = '';
  if (sel.kind === 'symbol') {
    const uses = sel.uses;
    html += `<section class="insp-section"><h3>Used in <span>${uses.length}</span></h3>${uses.length ? `<ul class="file-list">${uses.map((u) => {
      const at = m.index.get(u.file);
      const ref = u.refs[0];
      const meta = ref ? `line ${ref.line}` : `import · line ${u.import_line}`;
      return at === undefined ? '' : fileRow(at, `${u.local && u.local !== sel.symbol ? `as ${u.local} · ` : ''}${meta}`);
    }).join('')}</ul>` : '<p class="note">Nothing imports this function.</p>'}</section>`;
  }
  if (f.exports.length) {
    html += `<section class="insp-section"><h3>Exports <span>${f.exports.length}</span></h3><div class="chips">${f.exports.map((name) => (LIVE
      ? `<button class="chip" type="button" data-symbol="${esc(name)}" data-file2="${i}" aria-pressed="${sel.symbol === name}">${esc(name)}</button>`
      : `<span class="chip"${sel.staticSymbol === name ? ' aria-pressed="true"' : ''}>${esc(name)}</span>`)).join('')}</div>
      <p class="note" style="margin-top:8px">${LIVE ? 'Click a name to see only what uses that one export.' : 'Open this project with <strong>kernel map</strong> to trace one export at a time.'}</p></section>`;
  }
  const uses = m.imports[i].map((ei) => data.edges[ei][1]);
  if (uses.length) {
    const key = `uses-${i}`;
    const shown = expanded.has(key) ? uses : uses.slice(0, 8);
    html += `<section class="insp-section"><h3>Imports <span>${uses.length}</span></h3><ul class="file-list">${shown.map((t) => fileRow(t)).join('')}</ul>
      ${uses.length > shown.length ? `<button class="link-button" type="button" data-more="${key}">Show ${uses.length - shown.length} more</button>` : ''}</section>`;
  }
  if (m.co[i].length) {
    html += `<section class="insp-section"><h3>Often changed with it</h3><ul class="file-list">${m.co[i].slice(0, 6).map((c) => {
      const pct = Math.round((c.together / c.commits) * 100);
      return fileRow(c.other, `${pct}% of ${c.commits}${c.linked ? '' : ' · no import'}`);
    }).join('')}</ul></section>`;
  }
  if (m.cycleOf[i] >= 0) {
    const cyc = data.cycles[m.cycleOf[i]];
    html += `<section class="insp-section"><h3>In an import cycle <span>${cyc.length} files</span></h3><ul class="file-list">${cyc.map((c) => fileRow(c)).join('')}</ul></section>`;
  }
  if (LIVE) {
    html += `<section class="insp-section"><h3>Source</h3><div id="source-slot"><button class="button quiet" type="button" id="load-source">Show source</button></div></section>`;
  }
  return html;
}

function renderInspector() {
  const el = $('inspector-body');
  if (!data) return;
  $('clear-sel').hidden = !sel;
  if (!sel) {
    el.innerHTML = `
      <p class="insp-kind">Nothing selected</p>
      <h2 class="insp-title">Click any file on the map</h2>
      <p class="note" style="margin-top:8px">Its ripple shows every file that depends on it, step by step, and the tests to run.</p>
      <section class="insp-section"><h3>Keys</h3>
        <p class="note"><kbd>/</kbd> find · <kbd>F</kbd> fit the map · <kbd>Esc</kbd> clear</p>
        <p class="note"><kbd>[</kbd> sidebar · <kbd>]</kbd> details</p></section>
      ${problemsSection()}`;
    return;
  }
  const i = sel.sources[0];
  let head;
  if (sel.kind === 'changes') {
    head = `<p class="insp-kind">Your changes</p><h2 class="insp-title">${plural(sel.sources.length, 'changed file')}</h2>`;
  } else {
    const f = data.files[i];
    const g = m.groups[m.nodeGroup[i]];
    const kind = sel.kind === 'symbol' ? `Export in ${esc(base(f.path))}` : f.test ? 'Test file' : m.kind[i] ? KINDS[m.kind[i]].label : 'File';
    const title = sel.kind === 'symbol' ? esc(sel.symbol) : `<span class="dir">${esc(dirOf(f.path)).replace(/\//g, '/<wbr>')}</span>${esc(base(f.path))}`;
    head = `<p class="insp-kind"><span class="swatch" style="background:${g.css}"></span>${kind}${m.changed.has(i) ? '<span class="tag changed">changed</span>' : ''}</p><h2 class="insp-title">${title}</h2>`;
  }
  const counts = sel.affected
    ? `<b>${sel.affected.toLocaleString()}</b> affected · <b>${sel.runnable.length}</b> ${sel.runnable.length === 1 ? 'test' : 'tests'} · <b>${sel.maxD}</b> ${sel.maxD === 1 ? 'step' : 'steps'} deep`
    : sel.kind === 'symbol' ? 'Nothing else uses this export.' : sel.kind === 'changes' ? 'Nothing else depends on these files.' : 'Nothing imports this file.';
  el.innerHTML = `${head}<p class="insp-counts">${counts}</p>
    ${testSection()}
    ${affectedSection()}
    ${sel.kind === 'changes' ? '' : fileDetails(i)}
    ${problemsSection()}`;

  const copy = $('copy-cmd');
  if (copy) copy.addEventListener('click', () => copyText($('cmd').textContent, copy));
  const load = $('load-source');
  if (load) load.addEventListener('click', () => loadSource(i));
}

$('clear-sel').addEventListener('click', () => select(null));

function problemsSection() {
  const list = data.unresolved;
  if (!list.length) return '';
  const key = 'problems';
  const shown = expanded.has(key) ? list : list.slice(0, 5);
  return `<section class="insp-section"><h3>Kernel couldn't follow <span>${list.length}</span></h3>
    <ul class="file-list problems">${shown.map((u) => `<li><code>${esc(u.file)}:${u.line}</code> ${esc(u.reason)}</li>`).join('')}</ul>
    ${list.length > shown.length ? `<button class="link-button" type="button" data-more="${key}">Show ${list.length - shown.length} more</button>` : ''}
    <p class="note" style="margin-top:6px">Any of these might also depend on what you change.</p></section>`;
}

async function copyText(text, button) {
  try {
    await navigator.clipboard.writeText(text);
  } catch (_) {
    const area = document.createElement('textarea');
    area.value = text;
    document.body.append(area);
    area.select();
    document.execCommand('copy');
    area.remove();
  }
  button.innerHTML = `${icon.check}<span>Copied</span>`;
  setTimeout(() => { button.innerHTML = `${icon.copy}<span>Copy command</span>`; }, 1600);
}

async function loadSource(i) {
  const slot = $('source-slot');
  slot.innerHTML = '<div class="source"><div class="skeleton"></div><div class="skeleton" style="width:70%"></div><div class="skeleton" style="width:85%"></div></div>';
  try {
    const res = await fetch(`/api/source?path=${encodeURIComponent(data.files[i].path)}`, { cache: 'no-store' });
    const body = await res.json();
    if (!res.ok) throw new Error(body.error || 'failed');
    const hits = new Set(m.imports[i].map((ei) => data.edges[ei][4]));
    const lines = body.text.split('\n');
    slot.innerHTML = `<div class="source"><pre>${lines.map((l, n) => `<span class="ln${hits.has(n + 1) ? ' hit' : ''}" data-n="${n + 1}">${esc(l) || ' '}</span>`).join('')}</pre></div>
      ${body.truncated ? '<p class="note">Only the first 512 KB is shown.</p>' : ''}`;
  } catch (err) {
    slot.innerHTML = `<p class="note">Couldn't load the source: ${esc(err.message)}. <button class="link-button" type="button" id="load-source">Try again</button></p>`;
    $('load-source').addEventListener('click', () => loadSource(i));
  }
}

// ---------------------------------------------------------------- search

const input = $('search');
const results = $('search-results');
let hits = [], active = 0;

function search(q) {
  q = q.trim().toLowerCase();
  if (!q) return [];
  const out = [];
  data.files.forEach((f, i) => {
    const p = f.path.toLowerCase(), b = base(p);
    const score = b.startsWith(q) ? 4 : b.includes(q) ? 3 : p.includes(q) ? 1 : 0;
    if (score) out.push({ score, kind: 'file', i });
    for (const name of f.exports) {
      const n = name.toLowerCase();
      const s = n === q ? 5 : n.startsWith(q) ? 3.5 : n.includes(q) ? 2 : 0;
      if (s) out.push({ score: s, kind: 'symbol', i, name });
    }
  });
  out.sort((a, b) => b.score - a.score || (a.name || data.files[a.i].path).length - (b.name || data.files[b.i].path).length);
  return out.slice(0, 14);
}

function renderResults() {
  if (!input.value.trim()) { results.hidden = true; $('search-box').setAttribute('aria-expanded', 'false'); return; }
  results.hidden = false;
  $('search-box').setAttribute('aria-expanded', 'true');
  if (!hits.length) { results.innerHTML = '<li class="r-empty">No file or export by that name</li>'; return; }
  results.innerHTML = hits.map((h, n) => (h.kind === 'file'
    ? `<li role="option" data-n="${n}" aria-selected="${n === active}"><span class="r-main">${esc(base(data.files[h.i].path))}</span><span class="r-sub">${esc(data.files[h.i].path)}</span></li>`
    : `<li role="option" data-n="${n}" aria-selected="${n === active}"><span class="r-main">${esc(h.name)}</span><span class="r-sub"><span class="r-kind">export</span> in ${esc(data.files[h.i].path)}</span></li>`)).join('');
}

function choose(h) {
  input.value = '';
  hits = [];
  renderResults();
  input.blur();
  if (h.kind === 'file') selectFile(h.i, { focus: true });
  else selectSymbol(h.i, h.name).then(() => focusOn([h.i]));
}

input.addEventListener('input', () => { hits = search(input.value); active = 0; renderResults(); });
input.addEventListener('keydown', (e) => {
  if (e.key === 'ArrowDown') { active = Math.min(hits.length - 1, active + 1); renderResults(); e.preventDefault(); }
  else if (e.key === 'ArrowUp') { active = Math.max(0, active - 1); renderResults(); e.preventDefault(); }
  else if (e.key === 'Enter' && hits[active]) choose(hits[active]);
  else if (e.key === 'Escape') { input.value = ''; hits = []; renderResults(); input.blur(); }
});
results.addEventListener('mousedown', (e) => {
  const li = e.target.closest('[data-n]');
  if (li) { e.preventDefault(); choose(hits[Number(li.dataset.n)]); }
});
input.addEventListener('blur', () => setTimeout(() => { results.hidden = true; }, 120));
input.addEventListener('focus', renderResults);

document.addEventListener('keydown', (e) => {
  if (e.target.matches('input, textarea')) return;
  if (e.key === '/') { e.preventDefault(); input.focus(); }
  else if (e.key === 'f' || e.key === 'F') fit(true);
  else if (e.key === 'Escape' && sel) select(null);
  else if (e.key === '[') setPanel('rail', !panels.rail);
  else if (e.key === ']') setPanel('insp', !panels.insp);
});

// ---------------------------------------------------------------- data

function setStatus(state, text) {
  $('status').dataset.state = state;
  $('status-text').textContent = text;
}
const liveLabel = () => `Live · ${updatedAt ? updatedAt.toLocaleTimeString([], { hour: '2-digit', minute: '2-digit', second: '2-digit' }) : 'now'}`;

function apply(next) {
  const before = data && m ? new Set([...m.changed].map((i) => data.files[i].path)) : null;
  const keep = sel ? { kind: sel.kind, path: data.files[sel.sources[0]].path, symbol: sel.symbol } : null;
  data = next;
  m = build(data);
  updatedAt = new Date();
  $('project-name').textContent = data.project.name;
  document.title = `${data.project.name} · Kernel map`;
  if (before) {
    const now = performance.now();
    for (const i of m.changed) if (!before.has(data.files[i].path)) flares.set(i, now);
  }

  const note = $('stage-note');
  note.hidden = m.n > 0;
  if (!m.n) note.innerHTML = '<strong>No JavaScript or TypeScript files found</strong> in this folder.';

  renderExplore();
  renderKinds();
  if (!keep) {
    if (data.changes && data.changes.files.length) { setTab('changes'); selectChanges({ instant: false }); }
    else { setTab(data.changes ? 'changes' : 'explore'); select(null); }
    fit(false);
    if (sel) focusOn(sel.sources);
  } else if (keep.kind === 'changes') {
    selectChanges({ instant: true });
  } else {
    const i = m.index.get(keep.path);
    if (i === undefined) select(null);
    else if (keep.kind === 'symbol') selectSymbol(i, keep.symbol);
    else selectFile(i, { instant: true });
  }
  renderChanges();
  if (LIVE) setStatus('live', liveLabel());
  else setStatus('snapshot', `Snapshot · ${new Date(data.generated_at * 1000).toLocaleString([], { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' })}`);
}

async function load() {
  const res = await fetch('/api/graph', { cache: 'no-store' });
  if (!res.ok) throw new Error((await res.json()).error || 'failed');
  apply(await res.json());
}

async function poll() {
  try {
    const res = await fetch('/api/version', { cache: 'no-store' });
    const { version } = await res.json();
    if (version !== lastVersion) {
      lastVersion = version;
      setStatus('busy', 'Updating the map');
      await load();
    } else if ($('status').dataset.state !== 'busy') {
      setStatus('live', liveLabel());
    }
  } catch (_) {
    setStatus('lost', 'Disconnected · is kernel map still running?');
  }
  setTimeout(poll, 2000);
}

function resize() {
  const rect = canvas.getBoundingClientRect();
  dpr = window.devicePixelRatio || 1;
  const first = !W;
  W = rect.width;
  H = rect.height;
  canvas.width = Math.round(W * dpr);
  canvas.height = Math.round(H * dpr);
  if (first && m) fit(false);
  draw();
}
new ResizeObserver(resize).observe(canvas);
document.addEventListener('visibilitychange', draw);

let saved = null;
try { saved = localStorage.getItem('kernel-theme'); } catch (_) { /* private mode */ }
const prefersLight = matchMedia('(prefers-color-scheme: light)');
setTheme(saved || (prefersLight.matches ? 'light' : 'dark'), false);
prefersLight.addEventListener('change', (e) => { if (!saved) setTheme(e.matches ? 'light' : 'dark', false); });
$('theme-toggle').addEventListener('click', () => { saved = theme === 'dark' ? 'light' : 'dark'; setTheme(saved, true); });

async function start() {
  if (document.fonts && document.fonts.ready) await document.fonts.ready;
  if (LIVE) {
    poll();
  } else {
    apply(JSON.parse($('kernel-data').textContent));
  }
}
start();
})();
