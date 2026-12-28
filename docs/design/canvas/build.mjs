// Generator for the Atelier Paper design canvas artboards.
// Source of truth for docs/design/canvas/*.dc.html — edit here, re-run, re-seed.
import { writeFileSync } from 'node:fs';

export const light = {
  name: 'light',
  bg: '#f7f5f0', panel: '#fffefb', elev: '#ffffff',
  fg: '#1f1c19', fgMuted: '#5c554c', fgSubtle: '#767066',
  border: '#d9d3c8', borderStrong: '#847d72',
  accent: '#1f1c19', accentFg: '#f7f5f0',
  ok: '#2d5a4c', warn: '#7a4f12', err: '#96261f',
  track: '#847d72', selection: '#efeade', shadow: 'rgba(31,28,25,0.10)',
  void: '#8e8e8e', check1: '#ffffff', check2: '#e6e6e6',
  scrim: 'rgba(31,28,25,0.34)',
};

export const dark = {
  name: 'dark',
  bg: '#1c1a18', panel: '#232120', elev: '#2a2726',
  fg: '#ece7dd', fgMuted: '#a8a099', fgSubtle: '#918a80',
  border: '#38342f', borderStrong: '#807870',
  accent: '#ece7dd', accentFg: '#1c1a18',
  ok: '#6fbba0', warn: '#d6a04a', err: '#e8877f',
  track: '#807870', selection: '#2f2b27', shadow: 'rgba(0,0,0,0.40)',
  void: '#4a4a4a', check1: '#4f4f4f', check2: '#3d3d3d',
  scrim: 'rgba(0,0,0,0.52)',
};

const FONTS =
  '<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin>' +
  '<link rel="stylesheet" href="https://fonts.googleapis.com/css2?' +
  'family=Archivo:wght@400;500;600&family=Archivo+Narrow:wght@400;500;600' +
  '&family=Newsreader:opsz,wght@6..72,400;6..72,500&family=IBM+Plex+Mono:wght@400;500&display=swap">';

const SANS = "Archivo, 'Helvetica Neue', Helvetica, Arial, sans-serif";
const NAR = "'Archivo Narrow', Archivo, 'Helvetica Neue', Arial, sans-serif";
const DISP = "Newsreader, 'Iowan Old Style', Georgia, 'Times New Roman', serif";
const MONO = "'IBM Plex Mono', 'SFMono-Regular', Consolas, monospace";

function css(t) {
  return `
*{box-sizing:border-box}
body{margin:0;background:${t.bg};color:${t.fg};font-family:${SANS};font-size:13px;line-height:1.4;
  font-variant-numeric:tabular-nums;-webkit-font-smoothing:antialiased;text-rendering:optimizeLegibility}
a{color:${t.fg};text-decoration:underline;text-underline-offset:2px}
a:hover{color:${t.fgMuted}}
.mono{font-family:${MONO};font-variant-numeric:tabular-nums slashed-zero;letter-spacing:-0.01em}
.nar{font-family:${NAR}}
.disp{font-family:${DISP};font-weight:400}
.eyebrow{font-family:${NAR};font-size:10px;font-weight:600;letter-spacing:.14em;
  text-transform:uppercase;color:${t.fgSubtle}}
.sectitle{font-family:${DISP};font-size:14px;font-weight:400;color:${t.fg}}
.lbl{font-size:12px;color:${t.fgMuted}}
.val{font-size:12px;color:${t.fg}}
.sub{font-size:11px;color:${t.fgSubtle}}
.rule{height:1px;background:${t.border}}
.chip{display:inline-flex;align-items:center;gap:5px;height:20px;padding:0 6px;border:1px solid ${t.borderStrong};
  border-radius:2px;font-family:${NAR};font-size:10.5px;font-weight:500;letter-spacing:.04em;
  text-transform:uppercase;color:${t.fgMuted};background:${t.panel};white-space:nowrap}
.btn{display:inline-flex;align-items:center;justify-content:center;gap:6px;height:26px;padding:0 9px;
  border:1px solid ${t.borderStrong};border-radius:2px;background:${t.panel};color:${t.fg};font-size:12px}
.btn-primary{background:${t.accent};border-color:${t.accent};color:${t.accentFg};height:30px;padding:0 16px;
  font-size:13px;font-weight:500;letter-spacing:.01em}
.icobtn{display:inline-flex;align-items:center;justify-content:center;width:26px;height:26px;
  border:1px solid ${t.borderStrong};border-radius:2px;background:${t.panel};color:${t.fgMuted}}
.field{display:flex;align-items:center;height:26px;padding:0 8px;border:1px solid ${t.borderStrong};
  border-radius:2px;background:${t.elev};font-size:12px;color:${t.fg}}
.num{font-family:${MONO};font-size:12px;font-variant-numeric:tabular-nums slashed-zero;
  min-width:46px;height:24px;padding:0 6px;border:1px solid ${t.borderStrong};border-radius:2px;
  background:${t.elev};color:${t.fg};display:inline-flex;align-items:center;justify-content:flex-end}
.track{height:1px;background:${t.track};position:relative}
.thumbdot{position:absolute;top:-7px;width:14px;height:14px;background:${t.accent};border-radius:50%}
.tapstrip{position:relative;height:24px;display:flex;align-items:center}
.seg{display:inline-flex;border:1px solid ${t.borderStrong};border-radius:2px;overflow:hidden;flex:none}
.seg > span{display:inline-flex;align-items:center;height:24px;padding:0 7px;font-family:${NAR};
  font-size:10.5px;font-weight:500;letter-spacing:.04em;text-transform:uppercase;color:${t.fgMuted};
  background:${t.panel};border-right:1px solid ${t.borderStrong};white-space:nowrap}
.seg > span:last-child{border-right:0}
.seg > span[data-on]{background:${t.accent};color:${t.accentFg}}
.info{display:inline-flex;align-items:center;justify-content:center;width:24px;height:24px;flex:none}
.info::before{content:'i';display:flex;align-items:center;justify-content:center;width:13px;height:13px;
  border:1px solid ${t.borderStrong};border-radius:50%;color:${t.fgSubtle};font-family:${DISP};
  font-size:9px;line-height:1}
.focusring{outline:2px solid ${t.accent};outline-offset:1px}
.th{font-family:${NAR};font-size:10px;font-weight:600;letter-spacing:.1em;text-transform:uppercase;
  color:${t.fgSubtle};text-align:left;padding:0 8px 5px 0}
.td{font-size:12px;color:${t.fg};padding:6px 8px 6px 0;border-top:1px solid ${t.border}}
`;
}

export function page(t, body, extra = '') {
  return `<!doctype html>
<html>
<head>
  <meta charset="utf-8">
  <script src="./support.js"></script>
</head>
<body>
<x-dc>
<helmet>
  ${FONTS}
  <style>${css(t)}${extra}</style>
</helmet>
${body}
</x-dc>
</body>
</html>
`;
}

// ---------------------------------------------------------------- icon set
// Own hairline set: 16px box, 1.25px stroke, square caps, no rounded terminals.
const P = {
  plus: 'M8 3.5v9M3.5 8h9',
  folder: 'M2 4.5h4l1.4 1.6H14v6.4H2z',
  info: 'M8 2.5a5.5 5.5 0 100 11 5.5 5.5 0 000-11M8 6.6v4.2M8 4.9v.6',
  undo: 'M3 8h7.5a2.5 2.5 0 010 5H7M3 8l2.8-2.8M3 8l2.8 2.8',
  redo: 'M13 8H5.5a2.5 2.5 0 000 5H9M13 8l-2.8-2.8M13 8l-2.8 2.8',
  reset: 'M13 8a5 5 0 11-1.6-3.7M13 2v3h-3',
  chevron: 'M4.5 6.5L8 10l3.5-3.5',
  chevronR: 'M6.5 4.5L10 8l-3.5 3.5',
  search: 'M7 2.5a4.5 4.5 0 100 9 4.5 4.5 0 000-9M10.4 10.4L14 14',
  moon: 'M12.4 9.6A5 5 0 016.4 3.6 5.2 5.2 0 108 13.2a5.2 5.2 0 004.4-3.6',
  help: 'M8 2.5a5.5 5.5 0 100 11 5.5 5.5 0 000-11M6.3 6.3a1.7 1.7 0 013.4.2c0 1.2-1.7 1.3-1.7 2.6M8 11.4v.4',
  download: 'M8 2.5v7.5M5 7.2L8 10.2l3-3M3 13h10',
  grid: 'M2 2h12v12H2zM6 2v12M10 2v12M2 6h12M2 10h12',
  zoomIn: 'M7 2.5a4.5 4.5 0 100 9 4.5 4.5 0 000-9M10.4 10.4L14 14M7 5v4M5 7h4',
  zoomOut: 'M7 2.5a4.5 4.5 0 100 9 4.5 4.5 0 000-9M10.4 10.4L14 14M5 7h4',
  split: 'M8 2v12M2.5 4.5h3.5v7H2.5zM10 4.5h3.5v7H10z',
  expand: 'M2 5.5V2h3.5M14 10.5V14h-3.5M2 10.5V14h3.5M14 5.5V2h-3.5',
  dots: 'M4 8h.01M8 8h.01M12 8h.01',
  close: 'M4 4l8 8M12 4l-8 8',
  film: 'M2 4h12v8H2zM5 4v8M11 4v8',
  lock: 'M4.5 7.5h7v5h-7zM6 7.5V5.6a2 2 0 014 0v1.9',
  eye: 'M1.6 8S4 4.2 8 4.2 14.4 8 14.4 8 12 11.8 8 11.8 1.6 8 1.6 8M8 6.3a1.7 1.7 0 100 3.4 1.7 1.7 0 000-3.4',
};
export function ic(name, size = 16, color = 'currentColor', sw = 1.25) {
  return `<svg width="${size}" height="${size}" viewBox="0 0 16 16" fill="none" stroke="${color}" ` +
    `stroke-width="${sw}" stroke-linecap="square" stroke-linejoin="miter" aria-hidden="true">` +
    `<path d="${P[name]}"/></svg>`;
}

// ------------------------------------------------------- placeholder photo
// Flat-vector stand-in for a photograph: the most saturated thing on screen.
export function scene(w, h) {
  return `<svg width="${w}" height="${h}" viewBox="0 0 800 520" preserveAspectRatio="xMidYMid slice"
  style="display:block" aria-label="Placeholder photograph">
  <rect width="800" height="520" fill="#8fb0c2"/>
  <rect y="0" width="800" height="120" fill="#7ea3b8"/>
  <circle cx="612" cy="86" r="34" fill="#e8e0cf"/>
  <path d="M0 210 L118 118 L196 186 L268 132 L352 214 L432 158 L520 236 L610 168 L700 232 L800 176 L800 300 L0 300Z" fill="#5d6b72"/>
  <path d="M118 118 L152 152 L133 168 L104 148Z" fill="#f1efe8"/>
  <path d="M268 132 L302 176 L282 190 L252 160Z" fill="#f1efe8"/>
  <path d="M610 168 L642 202 L622 214 L596 190Z" fill="#f1efe8"/>
  <path d="M0 268 L150 196 L300 272 L470 214 L640 286 L800 228 L800 360 L0 360Z" fill="#47585e"/>
  <path d="M0 330 L200 286 L420 340 L640 300 L800 336 L800 400 L0 400Z" fill="#2f4a35"/>
  <path d="M0 372 L800 372 L800 520 L0 520Z" fill="#2c5566"/>
  <path d="M0 372 L800 372 L800 402 L0 402Z" fill="#3a687b"/>
  <path d="M0 470 L800 470 L800 520 L0 520Z" fill="#20414f"/>
  <g fill="#22381f">
    <path d="M60 470 L84 384 L108 470Z"/><path d="M120 470 L138 404 L156 470Z"/>
    <path d="M660 470 L690 372 L720 470Z"/><path d="M726 470 L748 396 L770 470Z"/>
    <path d="M20 470 L36 416 L52 470Z"/>
  </g>
  <g fill="#3c5c40">
    <path d="M96 470 L114 400 L132 470Z"/><path d="M700 470 L722 388 L744 470Z"/>
  </g>
  <path d="M0 452 L800 452 L800 470 L0 470Z" fill="#6f7a43"/>
</svg>`;
}

// ------------------------------------------------------------ small pieces
export function eyebrow(text, t) {
  return `<div class="eyebrow">${text}</div>`;
}
export function statusGlyph(kind, t) {
  const c = { ok: t.ok, err: t.err, warn: t.warn, run: t.fg, idle: t.fgSubtle }[kind];
  if (kind === 'run') {
    return `<span style="display:inline-block;width:7px;height:7px;border:1.25px solid ${c};flex:none"></span>`;
  }
  if (kind === 'idle') {
    return `<span style="display:inline-block;width:7px;height:7px;border:1.25px solid ${c};flex:none;opacity:.7"></span>`;
  }
  return `<span style="display:inline-block;width:7px;height:7px;background:${c};flex:none"></span>`;
}
const STATUS_KIND = {
  Ready: 'idle', Inspecting: 'run', Queued: 'idle', Decoding: 'run', Processing: 'run',
  Encoding: 'run', Verifying: 'run', Writing: 'run', Complete: 'ok', Skipped: 'idle',
  Canceled: 'idle', Failed: 'err',
};
export function statusBadge(label, t) {
  const kind = STATUS_KIND[label] || 'idle';
  const col = kind === 'ok' ? t.ok : kind === 'err' ? t.err : t.fgMuted;
  return `<span class="nar" style="display:inline-flex;align-items:center;gap:4px;font-size:10.5px;
    font-weight:500;letter-spacing:.05em;text-transform:uppercase;color:${col};white-space:nowrap">
    ${statusGlyph(kind, t)}${label}</span>`;
}
// Approximation badge — MUST always be visible, one of four states (contract §3.2).
export function previewBadge(state, t, bytes) {
  const base = `display:inline-flex;align-items:center;gap:6px;height:22px;padding:0 8px;border-radius:2px;
    font-family:${NAR};font-size:11px;font-weight:600;letter-spacing:.05em;text-transform:uppercase;white-space:nowrap`;
  const sq = (fill, border, extra = '') =>
    `<span style="width:8px;height:8px;flex:none;background:${fill};border:1.25px solid ${border};${extra}"></span>`;
  if (state === 'exact') {
    return `<span style="${base};background:${t.accent};color:${t.accentFg};border:1px solid ${t.accent}">
      ${sq(t.accentFg, t.accentFg)}Exact export preview${bytes ? ` <span class="mono" style="font-size:10.5px;letter-spacing:0;text-transform:none">· ${bytes}</span>` : ''}</span>`;
  }
  if (state === 'approx') {
    return `<span style="${base};background:${t.panel};color:${t.fg};border:1px solid ${t.borderStrong}">
      ${sq('transparent', t.fg, `background:repeating-linear-gradient(45deg,${t.fg} 0 1px,transparent 1px 3px)`)}Approximate preview</span>`;
  }
  if (state === 'pending') {
    return `<span style="${base};background:${t.panel};color:${t.warn};border:1px solid ${t.warn}">
      ${sq('transparent', t.warn, `background:linear-gradient(90deg,${t.warn} 50%,transparent 50%)`)}Preview pending · exact</span>`;
  }
  return `<span style="${base};background:transparent;color:${t.fgSubtle};border:1px dashed ${t.borderStrong}">
    ${sq('transparent', t.fgSubtle)}No preview</span>`;
}
// Change-summary chip: category + whether it discards information (contract §3.3).
export function changeChip(cat, discards, t) {
  const col = discards ? t.warn : t.fgMuted;
  const bd = discards ? t.warn : t.border;
  return `<span class="chip" style="color:${col};border-color:${bd}">
    ${discards ? `<span style="width:7px;height:7px;flex:none;background:${t.warn};clip-path:polygon(50% 0,100% 100%,0 100%)"></span>` : ''}
    ${cat} · ${discards ? 'discards' : 'keeps'}</span>`;
}

// Every control carries an accessible name (contract §7).
export function iconBtn(t, name, label, opts = {}) {
  const { size = 24, iconSize = 14, color = t.fgMuted, borderless = false, ml = false } = opts;
  return `<span class="icobtn" role="button" tabindex="0" aria-label="${label}" title="${label}"
    style="width:${size}px;height:${size}px;${borderless ? 'border:0;' : ''}${ml ? 'margin-left:auto;' : ''}">
    ${ic(name, iconSize, color)}</span>`;
}
export function infoBtn(label) {
  return `<span class="info" role="button" tabindex="0" aria-label="About ${label}" title="About ${label}"></span>`;
}
export function seg(items) {
  return `<span class="seg" role="group">${items
    .map(([label, on]) => `<span role="button" tabindex="0"${on ? ' data-on="1" aria-pressed="true"' : ' aria-pressed="false"'}>${label}</span>`)
    .join('')}</span>`;
}
