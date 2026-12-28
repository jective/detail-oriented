// Token sheet and component sheet.
import { ic, scene, statusBadge, previewBadge, changeChip } from './build.mjs';
import { paramRow } from './screens.mjs';
import { ratio, fmt } from './contrast.mjs';

const ROLES = [
  ['bg', 'bg', 'Window ground'],
  ['panel', 'panel', 'Panel surface'],
  ['elev', 'elev', 'Raised surface, fields'],
  ['fg', 'fg', 'Primary ink'],
  ['fg-muted', 'fgMuted', 'Labels, secondary'],
  ['fg-subtle', 'fgSubtle', 'Captions — on bg/panel only'],
  ['border', 'border', 'Decorative rule (not a boundary)'],
  ['border-strong', 'borderStrong', 'Every control boundary'],
  ['accent', 'accent', 'Primary action + selection'],
  ['accent-fg', 'accentFg', 'Text on accent'],
  ['accent-text', 'accent', 'Accent as text'],
  ['focus', 'accent', 'Focus ring, 2 px + 1 px offset'],
  ['ok', 'ok', 'Complete, verified, meets'],
  ['warn', 'warn', 'Discards, gated, stale'],
  ['err', 'err', 'Failed, blocking'],
  ['track', 'track', 'Slider / progress track'],
  ['selection', 'selection', 'Selected row wash'],
  ['canvas-void', 'void', 'Outside the image — neutral'],
];

function swatch(t, hex) {
  return `<span style="display:inline-block;width:26px;height:16px;background:${hex};
    border:1px solid ${t.borderStrong};flex:none"></span>`;
}

function tokenTable(t) {
  return `<table style="width:100%;border-collapse:collapse">
    <thead><tr><th class="th" style="padding-left:0">Role</th><th class="th"></th>
      <th class="th">Value</th><th class="th">Use</th></tr></thead>
    <tbody>${ROLES.map(([role, key, use]) => `<tr>
      <td class="td mono" style="padding-left:0;font-size:11.5px">${role}</td>
      <td class="td" style="width:34px">${swatch(t, t[key])}</td>
      <td class="td mono" style="font-size:11.5px;color:${t.fgMuted}">${t[key]}</td>
      <td class="td sub">${use}</td></tr>`).join('')}</tbody></table>`;
}

function pairs(t) {
  return [
    ['text', 'fg on panel', t.fg, t.panel, 4.5],
    ['text', 'fg on bg', t.fg, t.bg, 4.5],
    ['text', 'fg on selection', t.fg, t.selection, 4.5],
    ['text', 'fg-muted on panel', t.fgMuted, t.panel, 4.5],
    ['text', 'fg-muted on selection', t.fgMuted, t.selection, 4.5],
    ['text', 'fg-subtle on panel', t.fgSubtle, t.panel, 4.5],
    ['text', 'fg-subtle on bg', t.fgSubtle, t.bg, 4.5],
    ['text', 'accent-fg on accent', t.accentFg, t.accent, 4.5],
    ['text', 'ok on panel', t.ok, t.panel, 4.5],
    ['text', 'warn on panel', t.warn, t.panel, 4.5],
    ['text', 'err on panel', t.err, t.panel, 4.5],
    ['boundary', 'border-strong on panel', t.borderStrong, t.panel, 3],
    ['boundary', 'border-strong on bg', t.borderStrong, t.bg, 3],
    ['boundary', 'border-strong on selection', t.borderStrong, t.selection, 3],
    ['boundary', 'track on panel', t.track, t.panel, 3],
    ['boundary', 'accent on panel', t.accent, t.panel, 3],
    ['boundary', 'focus ring on bg', t.accent, t.bg, 3],
    ['boundary', 'canvas-void on bg', t.void, t.bg, 3],
  ];
}

function contrastTable(t) {
  const rows = pairs(t).map(([kind, label, a, b, floor]) => {
    const r = ratio(a, b);
    const pass = r >= floor;
    return `<tr>
      <td class="td sub" style="padding-left:0">${kind}</td>
      <td class="td" style="font-size:11.5px">${label}</td>
      <td class="td mono" style="font-size:11.5px;text-align:right">${fmt(r)}</td>
      <td class="td sub mono" style="font-size:10.5px">/ ${floor.toFixed(1)}</td>
      <td class="td">${pass
      ? `<span class="nar" style="font-size:10.5px;font-weight:600;letter-spacing:.05em;text-transform:uppercase;color:${t.ok}">Pass</span>`
      : `<span class="nar" style="font-size:10.5px;font-weight:600;letter-spacing:.05em;text-transform:uppercase;color:${t.err}">Fail</span>`}</td>
    </tr>`;
  }).join('');
  const worstText = Math.min(...pairs(t).filter((p) => p[0] === 'text').map((p) => ratio(p[2], p[3])));
  const worstBd = Math.min(...pairs(t).filter((p) => p[0] === 'boundary').map((p) => ratio(p[2], p[3])));
  return `<table style="width:100%;border-collapse:collapse">
    <thead><tr><th class="th" style="padding-left:0">Kind</th><th class="th">Pair</th>
      <th class="th" style="text-align:right">Measured</th><th class="th">Floor</th><th class="th"></th></tr></thead>
    <tbody>${rows}</tbody></table>
    <div style="display:flex;gap:14px;margin-top:8px">
      <span class="sub">Lowest text <span class="mono val">${fmt(worstText)}</span></span>
      <span class="sub">Lowest boundary <span class="mono val">${fmt(worstBd)}</span></span>
    </div>`;
}

function themeColumn(t, title) {
  return `<div style="flex:1;min-width:0;background:${t.panel};border:1px solid ${t.borderStrong};
    border-radius:2px;padding:14px 16px 16px">
    <div style="display:flex;align-items:baseline;gap:8px;margin-bottom:10px">
      <div class="disp" style="font-size:19px">${title}</div>
      <span class="chip">${t.name}</span>
    </div>
    ${tokenTable(t)}
    <div class="eyebrow" style="margin:16px 0 6px">Measured contrast</div>
    ${contrastTable(t)}
  </div>`;
}

export function tokenSheet(light, dark) {
  const t = light;
  return `<div style="width:1280px;min-height:1240px;background:${t.bg};padding:26px 28px 30px">
    <div style="display:flex;align-items:baseline;gap:12px;margin-bottom:4px">
      <div class="disp" style="font-size:30px;letter-spacing:-0.012em">Atelier Paper</div>
      <span class="eyebrow">Token sheet &#183; roles per contract &#167;8</span>
    </div>
    <div class="rule" style="margin:12px 0 18px"></div>
    <div style="display:flex;gap:22px;align-items:flex-start">
      ${themeColumn(light, 'Light — the reference')}
      ${themeColumn(dark, 'Dark — derived')}
    </div>
    <div style="display:flex;gap:22px;margin-top:22px;align-items:stretch">
      <div style="flex:1;background:${t.panel};border:1px solid ${t.borderStrong};border-radius:2px;padding:14px 16px">
        <div class="eyebrow" style="margin-bottom:9px">Type</div>
        <table style="width:100%;border-collapse:collapse"><tbody>
        ${[
      ['font-display', 'Newsreader', 'SIL OFL 1.1', 'Brand, dialog titles, section titles'],
      ['font-sans', 'Archivo', 'SIL OFL 1.1', 'Labels, values, body — tabular by default'],
      ['font-sans-narrow', 'Archivo Narrow', 'SIL OFL 1.1', 'Eyebrows, chips, table heads'],
      ['font-mono', 'IBM Plex Mono', 'SIL OFL 1.1', 'Bytes, hashes, samples, mappings'],
    ].map(([role, face, lic, use]) => `<tr>
          <td class="td mono" style="padding-left:0;font-size:11.5px">${role}</td>
          <td class="td" style="font-weight:500">${face}</td>
          <td class="td sub">${lic}</td>
          <td class="td sub">${use}</td></tr>`).join('')}
        </tbody></table>
        <div style="display:flex;gap:20px;margin-top:12px;align-items:baseline;flex-wrap:wrap">
          <span class="disp" style="font-size:30px">28 / 20 / 15</span>
          <span style="font-size:13px">13 body</span>
          <span style="font-size:12px">12 label</span>
          <span style="font-size:11px">11 caption <span class="mono sub">text-2xs</span></span>
          <span class="mono" style="font-size:12px">149,554 B &#183; 0.844 &#183; 4:2:0</span>
        </div>
      </div>
      <div style="width:400px;flex:none;background:${t.panel};border:1px solid ${t.borderStrong};border-radius:2px;padding:14px 16px">
        <div class="eyebrow" style="margin-bottom:9px">Motion</div>
        <table style="width:100%;border-collapse:collapse"><tbody>
        ${[
      ['dur', '120 ms', 'Hover, chip, focus, popover open'],
      ['dur-slow', '220 ms', 'Panel or drawer resize, dialog in'],
      ['—', '0 ms', 'Reduced motion: both become 0'],
    ].map(([a, b, c]) => `<tr><td class="td mono" style="padding-left:0;font-size:11.5px">${a}</td>
          <td class="td mono" style="font-size:11.5px">${b}</td><td class="td sub">${c}</td></tr>`).join('')}
        </tbody></table>
        <div class="sub" style="margin-top:10px">Never animated: split divider, zoom, canvas
          repaint, progress bars, badge state changes.</div>
      </div>
    </div>
  </div>`;
}

// ------------------------------------------------------------ component sheet
const ALL_STATUSES = ['Ready', 'Inspecting', 'Queued', 'Decoding', 'Processing', 'Encoding',
  'Verifying', 'Writing', 'Complete', 'Skipped', 'Canceled', 'Failed'];

function cell(t, title, inner, w) {
  return `<div style="${w ? `width:${w}px;flex:none;` : 'flex:1;min-width:0;'}background:${t.panel};
    border:1px solid ${t.borderStrong};border-radius:2px;overflow:hidden">
    <div class="eyebrow" style="padding:9px 12px 8px;border-bottom:1px solid ${t.border}">${title}</div>
    <div style="padding:12px">${inner}</div>
  </div>`;
}

function popover(t) {
  const line = (k, v, mono) => `<div style="display:flex;gap:10px;padding:3px 0">
    <span class="sub" style="width:74px;flex:none">${k}</span>
    <span class="${mono ? 'mono' : ''}" style="font-size:11.5px;flex:1">${v}</span></div>`;
  return `<div style="width:296px;background:${t.elev};border:1px solid ${t.borderStrong};border-radius:2px;
    box-shadow:0 3px 12px ${t.shadow};padding:11px 12px">
    <div style="display:flex;align-items:baseline;gap:8px;margin-bottom:7px">
      <span class="sectitle">Quality</span>
      <span class="chip" style="color:${t.warn};border-color:${t.warn}">Discards</span>
    </div>
    ${line('Range', '0 &#8211; 100 &#183; probed from this build', false)}
    ${line('Default', '75', true)}
    ${line('Maps to', 'WebPConfig.quality', true)}
    ${line('Effect', 'Higher values keep more detail and cost more bytes.', false)}
    ${line('Ignored', 'when lossless is on', false)}
  </div>`;
}

function progress(t, label, frac) {
  return `<div style="margin-bottom:9px">
    <div style="display:flex;align-items:baseline;gap:8px;margin-bottom:5px">
      <span class="lbl" style="flex:1">${label}</span>
      <span class="mono val" style="font-size:11.5px">${frac === null ? '&#8212;' : Math.round(frac * 100) + ' %'}</span>
    </div>
    <div style="height:3px;background:${t.track};position:relative;opacity:${frac === null ? 1 : 1}">
      ${frac === null
      ? `<div style="position:absolute;left:22%;width:30%;height:3px;background:${t.accent}"></div>`
      : `<div style="position:absolute;left:0;width:${Math.round(frac * 100)}%;height:3px;background:${t.accent}"></div>`}
    </div></div>`;
}

export function componentSheet(t) {
  const queueRowLike = (name, size, status, save) => {
    const saveCol = save === '&#8212;' ? t.fgSubtle : save.startsWith('+') ? t.err : t.ok;
    return `<div style="display:flex;align-items:center;gap:8px;height:38px;padding:0 8px;
      border-bottom:1px solid ${t.border}">
      <div style="width:24px;height:24px;flex:none;overflow:hidden;border:1px solid ${t.border}">${scene(24, 24)}</div>
      <div style="flex:1;min-width:0">
        <div style="display:flex;align-items:baseline;gap:6px">
          <span style="font-size:12px;font-weight:500;flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">${name}</span>
          <span class="mono" style="font-size:10.5px;color:${t.fgMuted}">${size}</span></div>
        <div style="display:flex;align-items:baseline;gap:6px;margin-top:1px">
          <span class="sub" style="font-size:10.5px;flex:1">2024-09/mountains</span>
          <span class="mono" style="font-size:10.5px;color:${saveCol}">${save}</span>
          ${statusBadge(status, t)}</div>
      </div></div>`;
  };
  const alphaSwatch = (label, inner) => `<div style="text-align:center">
    <div style="width:78px;height:56px;border:1px solid ${t.borderStrong};overflow:hidden;position:relative">${inner}</div>
    <div class="sub" style="margin-top:4px;font-size:10.5px">${label}</div></div>`;
  const checker = `background-image:linear-gradient(45deg,${t.check2} 25%,transparent 25%,transparent 75%,${t.check2} 75%),
    linear-gradient(45deg,${t.check2} 25%,transparent 25%,transparent 75%,${t.check2} 75%);
    background-size:12px 12px;background-position:0 0,6px 6px;background-color:${t.check1}`;
  const glyphAlpha = `<svg viewBox="0 0 78 56" width="78" height="56" style="position:absolute;inset:0">
    <circle cx="39" cy="28" r="17" fill="#2c5566"/><circle cx="39" cy="28" r="8" fill="#6f7a43"/></svg>`;

  return `<div style="width:1280px;min-height:1560px;background:${t.bg};padding:26px 28px 30px">
    <div style="display:flex;align-items:baseline;gap:12px">
      <div class="disp" style="font-size:30px;letter-spacing:-0.012em">Components</div>
      <span class="eyebrow">Anatomy &#167;3 &#183; states &#167;5 &#183; light theme</span>
    </div>
    <div class="rule" style="margin:12px 0 18px"></div>

    <div style="display:flex;gap:18px;align-items:flex-start">
      ${cell(t, 'Queue row &#183; twelve statuses', `<div style="border-top:1px solid ${t.border}">
        ${queueRowLike('IMG_3421.CR2', '4,711,882', 'Ready', '&#8212;')}
        ${queueRowLike('IMG_3422.CR2', '5,103,226', 'Inspecting', '&#8212;')}
        ${queueRowLike('IMG_3423.CR2', '4,655,901', 'Queued', '&#8212;')}
        ${queueRowLike('IMG_3424.CR2', '5,011,447', 'Decoding', '&#8212;')}
        ${queueRowLike('cover-flat.jpg', '8,442,001', 'Processing', '&#8212;')}
        ${queueRowLike('cover-spine.jpg', '7,110,884', 'Encoding', '&#8212;')}
        ${queueRowLike('scan_0071.tif', '18,224,640', 'Verifying', '&#8212;')}
        ${queueRowLike('scan_0072.tif', '18,224,640', 'Writing', '&#8212;')}
        ${queueRowLike('IMG_3418.CR2', '4,892,104', 'Complete', '&#8722;69.6%')}
        ${queueRowLike('proof-sheet-02.png', '2,118,443', 'Complete', '+4.6%')}
        ${queueRowLike('proof-sheet-03.png', '1,984,072', 'Skipped', '&#8212;')}
        ${queueRowLike('logo-mark.svg', '14,208', 'Canceled', '&#8212;')}
        <div style="position:relative">${queueRowLike('plate_014.psd', '96,410,112', 'Failed', '&#8212;')}
          <div style="display:flex;align-items:center;gap:7px;padding:6px 8px;border-left:2px solid ${t.err};
            background:${t.bg};border-bottom:1px solid ${t.border}">
            <span class="mono" style="font-size:10.5px;color:${t.err}">DO-1042</span>
            <span style="font-size:11.5px">Layered PSD exceeds the pixel limit.</span>
            <a href="#" style="font-size:11px;margin-left:auto">Detail</a></div></div>
        <div style="padding:9px 8px 2px"><span class="sub">Selected row</span></div>
        <div style="display:flex;align-items:center;gap:8px;height:38px;padding:0 8px 0 6px;
          background:${t.selection};border-left:2px solid ${t.accent};border-bottom:1px solid ${t.border}">
          <div style="width:24px;height:24px;flex:none;overflow:hidden;border:1px solid ${t.border}">${scene(24, 24)}</div>
          <div style="flex:1;min-width:0">
            <div style="display:flex;align-items:baseline;gap:6px">
              <span style="font-size:12px;font-weight:500;flex:1">IMG_3421.CR2</span>
              <span class="mono" style="font-size:10.5px;color:${t.fgMuted}">4,711,882</span></div>
            <div style="display:flex;align-items:baseline;gap:6px;margin-top:1px">
              <span style="font-size:10.5px;color:${t.fgMuted};flex:1">2024-09/mountains</span>
              ${statusBadge('Encoding', t)}</div></div></div>`, 420)}

      <div style="flex:1;min-width:0;display:flex;flex-direction:column;gap:18px">
        ${cell(t, 'Approximation badge &#183; always visible, four states', `
          <div style="display:flex;flex-wrap:wrap;gap:9px">
            ${previewBadge('exact', t, '149,554 B')}${previewBadge('approx', t)}
            ${previewBadge('pending', t)}${previewBadge('none', t)}
          </div>`)}
        ${cell(t, 'Parameter control &#183; at rest, then disclosed', `
          <div style="display:flex;gap:16px;align-items:flex-start">
            <div style="flex:1;min-width:0;border:1px solid ${t.border};border-radius:2px">
              ${paramRow(t, 'Quality', '78', '%', { pos: 0.78, discards: true })}
              <div style="border-top:1px solid ${t.border}"></div>
              ${paramRow(t, 'Effort', '6', '', { pos: 0.6 })}
              <div style="border-top:1px solid ${t.border}"></div>
              ${paramRow(t, 'Chroma', '4:2:0', '', { discards: true, noSlider: true })}
              <div style="border-top:1px solid ${t.border}"></div>
              ${paramRow(t, 'Alpha quality', '90', '%', { pos: 0.9, mixed: true })}
              <div style="border-top:1px solid ${t.border};padding:7px 12px;opacity:.72">
                <div style="display:flex;align-items:center;gap:6px">
                  <span class="lbl" style="flex:1">Near-lossless</span>
                  <span class="chip" style="color:${t.warn};border-color:${t.warn}">Gated</span>
                  <span class="num" style="color:${t.fgSubtle}">&#8212;</span><span class="info"></span></div>
                <div class="sub" style="margin-top:4px">Requires libwebp &#8805; 1.5</div>
              </div>
            </div>
            ${popover(t)}
          </div>`)}
        ${cell(t, 'Change summary', `
          <div style="display:flex;align-items:center;gap:8px;margin-bottom:9px">
            <span class="mono sub">5</span><span class="val" style="font-weight:500">Visually similar lossy</span>
            <span class="chip">Effective contract</span><span class="info" style="margin-left:auto"></span></div>
          <div style="display:flex;flex-wrap:wrap;gap:5px">
            ${changeChip('Geometry', true, t)}${changeChip('Chroma', true, t)}${changeChip('Quantization', true, t)}
            ${changeChip('Denoise', true, t)}${changeChip('Sharpening', true, t)}${changeChip('Bit depth', false, t)}
            ${changeChip('Gamut', false, t)}${changeChip('Alpha', false, t)}${changeChip('Metadata', true, t)}
            ${changeChip('Frames', false, t)}${changeChip('Palette', false, t)}</div>
          <div style="display:flex;align-items:center;gap:7px;margin-top:10px;padding:6px 8px;
            border-left:2px solid ${t.err};background:${t.bg}">
            <span class="mono" style="font-size:10.5px;color:${t.err}">DO-2007</span>
            <span style="font-size:11.5px">Target size is below the smallest feasible encode.</span></div>
          <div style="display:flex;align-items:center;gap:6px;margin-top:7px">
            <span class="sub">3 notes</span>${ic('chevronR', 12, t.fgSubtle)}
            <span class="chip" style="margin-left:auto;color:${t.warn};border-color:${t.warn}">Stale</span>
            <span class="sub">Settings changed since this result</span></div>`)}
      </div>
    </div>

    <div style="display:flex;gap:18px;margin-top:18px;align-items:flex-start">
      ${cell(t, 'Status badges', `<div style="display:flex;flex-direction:column;gap:7px">
        ${ALL_STATUSES.map((s) => statusBadge(s, t)).join('')}</div>`, 190)}
      ${cell(t, 'Table row &#183; savings may be negative', `
        <table style="width:100%;border-collapse:collapse">
          <thead><tr><th class="th" style="padding-left:0">File</th><th class="th">In</th><th class="th">Out</th>
            <th class="th">Saving</th><th class="th">Verified</th><th class="th">Engine</th></tr></thead>
          <tbody>
            ${[['IMG_3418.CR2', '4,892,104', '1,489,220', '&#8722;69.6%', t.ok, 'Decoded samples', 'libwebp 1.4.0'],
      ['proof-sheet-02.png', '2,118,443', '2,214,908', '+4.6%', t.err, 'Byte-exact', 'oxipng 9.1.2'],
      ['logo-mark.svg', '14,208', '&#8212;', '&#8212;', t.fgSubtle, '&#8212;', '&#8212;']]
      .map(([f, i, o, s, c, v, e]) => `<tr>
              <td class="td" style="padding-left:0">${f}</td>
              <td class="td mono" style="font-size:11.5px">${i}</td>
              <td class="td mono" style="font-size:11.5px">${o}</td>
              <td class="td mono" style="font-size:11.5px;color:${c}">${s}</td>
              <td class="td sub">${v}</td><td class="td mono sub" style="font-size:10.5px">${e}</td></tr>`).join('')}
          </tbody></table>`)}
      ${cell(t, 'Alpha background &#183; checker only under the image', `
        <div style="display:flex;gap:12px">
          ${alphaSwatch('Checkerboard', `<div style="position:absolute;inset:0;${checker}"></div>${glyphAlpha}`)}
          ${alphaSwatch('Black', `<div style="position:absolute;inset:0;background:#000"></div>${glyphAlpha}`)}
          ${alphaSwatch('White', `<div style="position:absolute;inset:0;background:#fff"></div>${glyphAlpha}`)}
          ${alphaSwatch('Void', `<div style="position:absolute;inset:0;background:${t.void}"></div>${glyphAlpha}`)}
        </div>
        <div class="sub" style="margin-top:9px">Checker and void stay neutral in both themes.</div>`, 400)}
    </div>

    <div style="display:flex;gap:18px;margin-top:18px;align-items:flex-start">
      ${cell(t, 'Empty states', `
        <div style="display:flex;flex-direction:column;gap:12px">
          ${[['Nothing queued', 'Add files'], ['Nothing selected', 'Select all'],
      ['No preview', 'Render preview'], ['No measurement', 'Measure']]
      .map(([l, a]) => `<div style="display:flex;align-items:center;gap:10px;padding:11px 12px;
            border:1px dashed ${t.borderStrong};border-radius:2px">
            <span class="val" style="flex:1">${l}</span><span class="btn">${a}</span></div>`).join('')}
        </div>`, 300)}
      ${cell(t, 'Loading', `${progress(t, 'Encoding &#183; 3 of 18', 0.42)}
        ${progress(t, 'Verifying &#183; no percentage offered', null)}
        <div class="sub" style="margin-top:2px">Indeterminate bars travel; they never fake a number.</div>
        <div style="display:flex;align-items:center;gap:8px;margin-top:11px;padding:6px 8px;background:${t.bg};
          border-left:2px solid ${t.borderStrong}">
          <span style="font-size:11.5px;flex:1">Pause between files</span>
          <span class="chip">Queued work only</span></div>`, 300)}
      ${cell(t, 'Error, disabled-with-reason, demo mode, focus', `
        <div style="display:flex;align-items:flex-start;gap:8px;padding:8px 10px;border-left:2px solid ${t.err};
          background:${t.bg};margin-bottom:10px">
          <span class="mono" style="font-size:10.5px;color:${t.err};flex:none">DO-1042</span>
          <div style="flex:1">
            <div style="font-size:12px">Layered PSD exceeds the pixel limit.</div>
            <div class="sub" style="margin-top:2px">Raise the limit in Settings, or flatten the file.</div>
          </div>
          <a href="#" style="font-size:11px;flex:none">Detail</a></div>
        <div style="display:flex;align-items:center;gap:8px;margin-bottom:10px">
          <span class="btn" style="opacity:.6">JPEG XL</span>
          <span class="chip" style="color:${t.warn};border-color:${t.warn}">Gated</span>
          <span class="sub">Not in this build</span></div>
        <div style="display:flex;align-items:center;gap:8px;padding:6px 9px;border:1px solid ${t.warn};
          border-radius:2px;margin-bottom:12px">
          <span style="width:8px;height:8px;flex:none;background:${t.warn};clip-path:polygon(50% 0,100% 100%,0 100%)"></span>
          <span style="font-size:11.5px;flex:1">Demo mode &#183; no native backend</span>
          <span class="chip" style="color:${t.warn};border-color:${t.warn}">Estimates only</span></div>
        <div style="display:flex;align-items:center;gap:14px">
          <span class="btn btn-primary focusring">Export&#8230;</span>
          <span class="btn focusring">Cancel</span>
          <span class="sub">focus &#183; 2 px, 1 px offset</span></div>`)}
    </div>

    <div style="display:flex;gap:18px;margin-top:18px;align-items:flex-start">
      ${cell(t, 'Difference mode &#183; a measurement map with its own legend', `
        <div style="display:flex;gap:14px;align-items:flex-start">
          <div style="width:210px;height:136px;flex:none;border:1px solid ${t.borderStrong};overflow:hidden;
            background:#101014;position:relative">
            <svg viewBox="0 0 210 136" width="210" height="136">
              <rect width="210" height="136" fill="#0e1013"/>
              <path d="M0 60 L40 30 L70 52 L104 22 L140 58 L176 34 L210 56 L210 90 L0 90Z" fill="#3a3f52"/>
              <path d="M18 84 L44 46 L70 84Z" fill="#7c6ba8"/>
              <path d="M150 84 L176 44 L202 84Z" fill="#b08bc6"/>
              <rect y="96" width="210" height="40" fill="#1a1d24"/>
            </svg>
          </div>
          <div style="flex:1">
            <div class="sectitle" style="margin-bottom:6px">Butteraugli distance map</div>
            <div style="display:flex;align-items:center;gap:7px;margin-bottom:8px">
              <span style="flex:1;height:8px;background:linear-gradient(90deg,#0e1013,#3a3f52,#7c6ba8,#e6d8f2)"></span>
            </div>
            <div style="display:flex;gap:16px;flex-wrap:wrap">
              <span class="sub">min <span class="mono val">0.00</span></span>
              <span class="sub">max <span class="mono val">3.42</span></span>
              <span class="sub">units <span class="val">JND</span></span>
              <span class="sub">amplification <span class="mono val">4&#215;</span></span>
              <span class="sub">lower is better</span>
              <span class="sub">extent <span class="val">full image</span></span>
              <span class="sub">Butteraugli <span class="mono val">1.9</span></span>
            </div>
          </div>
        </div>`)}
      ${cell(t, 'Histogram panel &#183; badged with its producing path', `
        <div style="display:flex;align-items:center;gap:8px;margin-bottom:8px">
          <span class="sectitle" style="flex:1">Processed</span>
          <span class="chip">Source-referred</span></div>
        <svg viewBox="0 0 240 76" width="100%" height="76" style="display:block">
          <rect width="240" height="76" fill="${t.bg}"/>
          ${Array.from({ length: 60 }, (_, i) => {
      const h = Math.round(8 + 58 * Math.exp(-Math.pow((i - 26) / 13, 2)) + (i % 5) * 1.5);
      return `<rect x="${i * 4}" y="${76 - h}" width="3" height="${h}" fill="${t.fgMuted}"/>`;
    }).join('')}
        </svg>
        <div style="display:flex;gap:14px;margin-top:8px">
          <span class="sub">clipped low <span class="mono val">1,204</span></span>
          <span class="sub">clipped high <span class="mono val">0</span></span>
          <span class="sub">via <span class="mono val">libvips 8.15.3</span></span>
        </div>`, 300)}
    </div>
  </div>`;
}
