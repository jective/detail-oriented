// Panels and screens for the Atelier Paper canvas. Imports primitives from build.mjs.
import { ic, scene, statusBadge, previewBadge, changeChip } from './build.mjs';
import { themeControl } from './theme.mjs';

export const QUEUE = [
  ['IMG_3418.CR2', '2024-09/mountains', '4,892,104', 'Complete', '−69.6%'],
  ['IMG_3419.CR2', '2024-09/mountains', '5,220,013', 'Complete', '−69.1%'],
  ['IMG_3420.CR2', '2024-09/mountains', '4,976,410', 'Complete', '−69.8%'],
  ['IMG_3421.CR2', '2024-09/mountains', '4,711,882', 'Encoding', '—'],
  ['IMG_3422.CR2', '2024-09/mountains', '5,103,226', 'Verifying', '—'],
  ['IMG_3423.CR2', '2024-09/mountains', '4,655,901', 'Decoding', '—'],
  ['IMG_3424.CR2', '2024-09/mountains', '5,011,447', 'Queued', '—'],
  ['scan_0071.tif', '2024-08/archive/plates', '18,224,640', 'Inspecting', '—'],
  ['scan_0072.tif', '2024-08/archive/plates', '18,224,640', 'Ready', '—'],
  ['scan_0073.tif', '2024-08/archive/plates', '17,993,216', 'Ready', '—'],
  ['plate_014.psd', '2024-08/archive/plates', '96,410,112', 'Failed', '—'],
  ['proof-sheet-02.png', 'proofs/september', '2,118,443', 'Complete', '+4.6%'],
  ['proof-sheet-03.png', 'proofs/september', '1,984,072', 'Skipped', '—'],
  ['logo-mark.svg', 'brand/marks', '14,208', 'Canceled', '—'],
  ['cover-flat.jpg', 'print/covers', '8,442,001', 'Writing', '—'],
  ['cover-spine.jpg', 'print/covers', '7,110,884', 'Processing', '—'],
  ['texture-linen.heic', 'textures', '3,204,776', 'Ready', '—'],
  ['texture-stone.heic', 'textures', '3,884,120', 'Ready', '—'],
];

export function queueRow(t, r, selected) {
  const [name, path, size, status, save] = r;
  const saveCol = save === '—' ? t.fgSubtle : save.startsWith('+') ? t.err : t.ok;
  const pad = selected ? '0 10px 0 8px' : '0 10px';
  return `<div style="display:flex;align-items:center;gap:8px;height:38px;padding:${pad};
    border-bottom:1px solid ${t.border};background:${selected ? t.selection : 'transparent'};
    ${selected ? `border-left:2px solid ${t.accent};` : ''}">
    <div style="width:24px;height:24px;flex:none;overflow:hidden;border:1px solid ${t.border}">${scene(24, 24)}</div>
    <div style="flex:1;min-width:0">
      <div style="display:flex;align-items:baseline;gap:6px">
        <span style="font-size:12px;font-weight:500;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1">${name}</span>
        <span class="mono" style="font-size:10.5px;color:${t.fgMuted};flex:none">${size}</span>
      </div>
      <div style="display:flex;align-items:baseline;gap:6px;margin-top:1px">
        <span class="sub" style="font-size:10.5px;color:${selected ? t.fgMuted : t.fgSubtle};overflow:hidden;text-overflow:ellipsis;white-space:nowrap;flex:1">${path}</span>
        <span class="mono" style="font-size:10.5px;color:${saveCol};flex:none">${save}</span>
        <span style="flex:none">${statusBadge(status, t)}</span>
      </div>
    </div>
  </div>`;
}

export function queuePanel(t, width = 300, rows = QUEUE) {
  const sortChip = (l, active) =>
    `<span class="chip" style="height:24px;${active ? `color:${t.accentFg};background:${t.accent};border-color:${t.accent}` : ''}">${l}${active ? ' &#8595;' : ''}</span>`;
  return `<div style="width:${width}px;flex:none;background:${t.panel};border-right:1px solid ${t.border};
    display:flex;flex-direction:column;overflow:hidden">
    <div style="display:flex;align-items:center;justify-content:space-between;padding:10px 10px 8px">
      <div class="eyebrow">Queue</div>
      <div style="display:flex;gap:4px">
        <span class="icobtn">${ic('plus', 14, t.fgMuted)}</span>
        <span class="icobtn">${ic('folder', 14, t.fgMuted)}</span>
      </div>
    </div>
    <div style="padding:0 10px 8px;display:flex;flex-direction:column;gap:6px">
      <div class="field" style="gap:6px">${ic('search', 13, t.fgSubtle)}<span style="color:${t.fgSubtle}">Filter</span></div>
      <div style="display:flex;gap:4px;align-items:center">
        ${sortChip('Name', true)}${sortChip('Size')}${sortChip('Status')}${sortChip('Savings')}
        <span class="icobtn" style="width:24px;height:24px;margin-left:auto">${ic('dots', 13, t.fgMuted)}</span>
      </div>
      <div style="display:flex;align-items:center;gap:8px">
        <span class="sub">1 selected</span><a href="#" style="font-size:11px">Clear</a>
        <span class="sub" style="margin-left:auto">18 of 82</span>
      </div>
    </div>
    <div class="rule"></div>
    <div style="flex:1;overflow:hidden">${rows.map((r, i) => queueRow(t, r, i === 3)).join('')}</div>
  </div>`;
}

export function viewerPanel(t, w, previewState = 'exact', bytes = '149,554 B', imgW = 700) {
  const modeChip = (l, active) =>
    `<span class="chip" style="height:24px;font-size:11px;${active ? `color:${t.accentFg};background:${t.accent};border-color:${t.accent}` : ''}">${l}</span>`;
  const imgH = Math.round(imgW * 520 / 800);
  const inspRow = (label, prec, vals) => `<tr>
    <td style="padding:2px 12px 2px 0;font-size:11px;color:${t.fgMuted};white-space:nowrap">${label}
      <span class="sub" style="font-size:10px">${prec}</span></td>
    <td class="mono" style="font-size:11px;text-align:right;white-space:nowrap">${vals}</td></tr>`;
  return `<div style="width:${w}px;flex:none;display:flex;flex-direction:column;background:${t.bg};overflow:hidden">
    <div style="display:flex;align-items:center;gap:5px;height:40px;padding:0 10px;
      border-bottom:1px solid ${t.border};background:${t.panel}">
      ${modeChip('Split', true)}${modeChip('Side by side')}${modeChip('Toggle')}${modeChip('Loupe')}${modeChip('Difference')}
      <span style="width:1px;height:18px;background:${t.border};margin:0 3px"></span>
      <span class="icobtn" style="width:24px;height:24px">${ic('zoomOut', 13, t.fgMuted)}</span>
      <span class="mono" style="font-size:11.5px;min-width:46px;text-align:center">100 %</span>
      <span class="icobtn" style="width:24px;height:24px">${ic('zoomIn', 13, t.fgMuted)}</span>
      ${modeChip('Fit')}${modeChip('200 %')}
      <span style="width:1px;height:18px;background:${t.border};margin:0 3px"></span>
      <span class="icobtn" style="width:24px;height:24px">${ic('grid', 13, t.fgMuted)}</span>
      <span class="icobtn" style="width:24px;height:24px">${ic('eye', 13, t.fgMuted)}</span>
      <span class="icobtn" style="width:24px;height:24px;margin-left:auto">${ic('expand', 13, t.fgMuted)}</span>
    </div>
    <div style="flex:1;position:relative;background:${t.void};display:flex;align-items:center;justify-content:center">
      <div style="position:relative;width:${imgW}px;height:${imgH}px;border:1px solid rgba(0,0,0,.38);overflow:hidden">
        ${scene(imgW, imgH)}
        <div style="position:absolute;top:0;bottom:0;left:50%;width:1px;background:${t.accent}"></div>
        <div style="position:absolute;top:50%;left:50%;transform:translate(-50%,-50%);width:16px;height:16px;
          border-radius:50%;background:${t.bg};border:1.25px solid ${t.accent}"></div>
        <div class="nar" style="position:absolute;bottom:0;left:0;padding:2px 7px;background:${t.bg};color:${t.fg};
          font-size:10px;font-weight:600;letter-spacing:.14em;text-transform:uppercase">Source</div>
        <div class="nar" style="position:absolute;bottom:0;right:0;padding:2px 7px;background:${t.bg};color:${t.fg};
          font-size:10px;font-weight:600;letter-spacing:.14em;text-transform:uppercase">Output</div>
      </div>
      <div style="position:absolute;top:12px;right:14px">${previewBadge(previewState, t, bytes)}</div>
      <div style="position:absolute;bottom:14px;left:14px;background:${t.panel};border:1px solid ${t.border};
        border-radius:2px;padding:7px 9px;box-shadow:0 1px 3px ${t.shadow}">
        <div class="eyebrow" style="margin-bottom:5px">Pixel inspector</div>
        <table style="border-collapse:collapse">
          ${inspRow('Source sample', '16-bit', 'R 32,896&nbsp; G 36,494&nbsp; B 33,410')}
          ${inspRow('Output sample', '8-bit', 'R 128&nbsp; G 142&nbsp; B 130')}
          ${inspRow('Display RGB', 'sRGB', 'R 127&nbsp; G 141&nbsp; B 129')}
          <tr><td colspan="2" style="padding-top:4px;border-top:1px solid ${t.border}">
            <span class="mono" style="font-size:11px;color:${t.fgMuted}">x 1,428&nbsp;&nbsp; y 902</span></td></tr>
        </table>
      </div>
    </div>
    <div style="height:44px;flex:none;display:flex;align-items:center;gap:9px;padding:0 12px;
      border-top:1px solid ${t.border};background:${t.panel}">
      <span class="chip" style="height:22px;font-size:11px;color:${t.accentFg};background:${t.accent};border-color:${t.accent}">Compression only</span>
      <span class="chip" style="height:24px;font-size:11px">Total processing change</span>
      <span class="info"></span>
      <span style="width:1px;height:18px;background:${t.border}"></span>
      <span class="lbl">Output</span><span class="mono val">149,554 B</span>
      <span class="chip" style="color:${t.ok};border-color:${t.ok}">Exact</span>
      <span class="lbl" style="margin-left:4px">Saving</span><span class="mono val" style="color:${t.ok}">&#8722;69.6 %</span>
      <span class="lbl" style="margin-left:4px">Render</span><span class="mono val">412 ms</span>
      <span class="btn" style="margin-left:auto">Preview exact export</span>
    </div>
  </div>`;
}

// -------------------------------------------------------- export settings panel
export function paramRow(t, label, value, unit, opts = {}) {
  const { discards = false, pos = 0.5, mixed = false, noSlider = false } = opts;
  return `<div style="padding:7px 12px">
    <div style="display:flex;align-items:center;gap:6px">
      <span class="lbl" style="flex:1">${label}</span>
      ${discards ? `<span class="chip" style="color:${t.warn};border-color:${t.warn}">Discards</span>` : ''}
      ${mixed ? `<span class="chip" style="border-color:${t.borderStrong}">Mixed</span>` : ''}
      <span class="num">${value}</span>
      <span class="sub" style="min-width:16px">${unit}</span>
      <span class="info"></span>
    </div>
    ${noSlider ? '' : `<div class="track" style="margin:8px 2px 2px">
      <div style="position:absolute;left:0;top:0;height:2px;top:-1px;width:${Math.round(pos * 100)}%;background:${t.accent}"></div>
      <div class="thumbdot" style="left:calc(${Math.round(pos * 100)}% - 5px)"></div></div>`}
  </div>`;
}

const CONTRACTS = [
  ['1', 'Original file preservation', false],
  ['2', 'Reversible JPEG storage', false],
  ['3', 'Decoded-sample lossless', false],
  ['4', 'Appearance optimisation', false],
  ['5', 'Visually similar lossy', true],
];

export function settingsPanel(t, width = 360) {
  const accordion = (title) => `<div style="display:flex;align-items:center;gap:8px;height:32px;padding:0 12px;
    border-top:1px solid ${t.border}">
    ${ic('chevronR', 13, t.fgSubtle)}<span class="sectitle" style="flex:1">${title}</span>
    <span class="icobtn" style="width:24px;height:24px;border:0">${ic('reset', 12, t.fgSubtle)}</span></div>`;
  return `<div style="width:${width}px;flex:none;background:${t.panel};border-left:1px solid ${t.border};
    display:flex;flex-direction:column;overflow:hidden">
    <div style="display:flex;align-items:center;gap:5px;padding:10px 12px 8px">
      <div class="eyebrow" style="flex:1">Export settings</div>
      <span class="icobtn" style="width:24px;height:24px">${ic('undo', 13, t.fgMuted)}</span>
      <span class="icobtn" style="width:24px;height:24px">${ic('redo', 13, t.fgMuted)}</span>
      <span class="icobtn" style="width:24px;height:24px">${ic('reset', 13, t.fgMuted)}</span>
    </div>
    <div style="padding:0 12px 9px;display:flex;flex-direction:column;gap:7px">
      <div>
        <div class="eyebrow" style="font-size:9.5px;margin-bottom:4px">Destination format</div>
        <div class="field" style="justify-content:space-between">
          <span>WebP <span style="color:${t.fgSubtle}">&#183; .webp</span></span>${ic('chevron', 13, t.fgMuted)}
        </div>
      </div>
      <div style="display:flex;align-items:center;gap:6px">
        <span class="chip" style="height:22px;font-size:11px;color:${t.accentFg};background:${t.accent};border-color:${t.accent}">Basic</span>
        <span class="chip" style="height:22px;font-size:11px">Advanced</span>
        <span class="sub" style="margin-left:auto">14 hidden</span>
      </div>
      <div style="display:flex;align-items:center;gap:8px">
        <span style="width:26px;height:15px;border:1px solid ${t.borderStrong};border-radius:2px;
          background:${t.accent};position:relative;flex:none">
          <span style="position:absolute;top:1px;right:1px;width:11px;height:11px;background:${t.accentFg}"></span></span>
        <span class="lbl" style="flex:1">Selected items only</span>
        <span class="chip" style="border-color:${t.borderStrong}">Mixed</span>
      </div>
    </div>
    <div class="rule"></div>
    <div style="padding:9px 12px">
      <div style="display:flex;align-items:center;gap:6px;margin-bottom:6px">
        <div class="eyebrow" style="flex:1">Change summary</div>
        <span class="sub">4 notes</span>${ic('chevronR', 12, t.fgSubtle)}
      </div>
      <div style="display:flex;align-items:center;gap:6px;margin-bottom:7px">
        <span class="mono" style="font-size:10.5px;color:${t.fgSubtle}">5</span>
        <span class="val" style="font-weight:500">Visually similar lossy</span>
        <span class="info" style="margin-left:auto"></span>
      </div>
      <div style="display:flex;flex-wrap:wrap;gap:4px">
        ${changeChip('Geometry', true, t)}${changeChip('Chroma', true, t)}${changeChip('Quantization', true, t)}
        ${changeChip('Metadata', true, t)}${changeChip('Alpha', false, t)}${changeChip('Bit depth', false, t)}
        ${changeChip('Gamut', false, t)}
      </div>
    </div>
    <div class="rule"></div>
    ${paramRow(t, 'Quality', '78', '%', { pos: 0.78, discards: true })}
    ${paramRow(t, 'Effort', '6', '', { pos: 0.6 })}
    ${paramRow(t, 'Target size', '150', 'KB', { pos: 0.34 })}
    ${paramRow(t, 'Chroma subsampling', '4:2:0', '', { discards: true, noSlider: true })}
    <div style="border-top:1px solid ${t.border};padding:9px 12px 4px">
      <div style="display:flex;align-items:center;gap:8px;margin-bottom:6px">
        ${ic('chevron', 13, t.fgSubtle)}<span class="sectitle" style="flex:1">Loss contract &amp; locks</span>
        <span class="icobtn" style="width:24px;height:24px;border:0">${ic('reset', 12, t.fgSubtle)}</span>
      </div>
      ${CONTRACTS.map(([n, name, active]) => `<div style="display:flex;align-items:center;gap:8px;height:23px">
        <span class="mono" style="font-size:10.5px;color:${t.fgSubtle};width:10px">${n}</span>
        <span style="width:8px;height:8px;flex:none;border:1.25px solid ${active ? t.accent : t.borderStrong};
          background:${active ? t.accent : 'transparent'}"></span>
        <span style="font-size:12px;color:${active ? t.fg : t.fgMuted};flex:1">${name}</span>
        ${active ? `<span class="chip">Effective</span>` : ''}
        <span class="info"></span>
      </div>`).join('')}
      <div style="display:flex;align-items:center;gap:8px;height:26px;margin-top:2px">
        ${ic('lock', 13, t.fgMuted)}<span class="lbl" style="flex:1">Locked parameters</span>
        <span class="mono val">2</span>
      </div>
    </div>
    ${accordion('Geometry')}${accordion('Colour')}${accordion('Metadata')}
    ${accordion('Preprocessing')}${accordion('Protection masks')}
  </div>`;
}

// ------------------------------------------------------------------ chrome
export function header(t, width, interactive = false) {
  return `<div style="display:flex;align-items:center;height:60px;padding:0 16px;background:${t.panel};
    border-bottom:1px solid ${t.border}">
    <div style="display:flex;flex-direction:column;justify-content:center">
      <div class="disp" style="font-size:26px;line-height:1.02;letter-spacing:-0.012em">DetailOriented <span style="color:${t.fgMuted}">Pro</span></div>
      <div class="nar" style="font-size:9px;font-weight:600;letter-spacing:.2em;text-transform:uppercase;
        color:${t.fgSubtle};margin-top:2px">Image compression &#183; offline</div>
    </div>
    <div style="margin-left:auto;display:flex;align-items:center;gap:6px">
      <span class="chip" style="height:22px;font-size:11px">${ic('lock', 12, t.fgMuted)} Originals protected</span>
      ${interactive ? themeControl() : `<span class="icobtn">${ic('moon', 14, t.fgMuted)}</span>`}
      <span class="icobtn">${ic('help', 14, t.fgMuted)}</span>
      <span class="btn btn-primary" style="margin-left:4px">${ic('download', 14, t.accentFg)} Export&#8230;</span>
    </div>
  </div>`;
}

export function statusBar(t) {
  return `<div style="display:flex;align-items:center;height:26px;padding:0 12px;background:${t.panel};
    border-top:1px solid ${t.border};gap:10px">
    <span class="sub">82 items &#183; 4 complete &#183; 6 ready &#183; 1 failed</span>
    <span style="width:1px;height:12px;background:${t.border}"></span>
    <span class="mono sub" style="font-size:10.5px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">
      D:\\work\\exports\\2026-09-08\\</span>
    <span class="mono sub" style="font-size:10.5px;margin-left:auto;white-space:nowrap">
      IPC named-pipe &#183; do-worker 0.4.2</span>
  </div>`;
}

export function mainWindow(t, w = 1440, h = 900, themed = false) {
  const viewerW = w - 300 - 360;
  return `<div ${themed ? 'data-theme="{{theme}}"' : ''} style="width:${w}px;height:${h}px;display:flex;
    flex-direction:column;background:${t.bg};overflow:hidden">
    ${header(t, w, themed)}
    <div style="flex:1;display:flex;min-height:0">
      ${queuePanel(t)}
      ${viewerPanel(t, viewerW)}
      ${settingsPanel(t)}
    </div>
    ${statusBar(t)}
  </div>`;
}
