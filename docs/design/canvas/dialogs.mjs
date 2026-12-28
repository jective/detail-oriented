// Dialogs and the compact layout.
import { ic, scene, previewBadge } from './build.mjs';
import { statusBar } from './screens.mjs';
import { themeControl } from './theme.mjs';

export function dialogFrame(t, title, w, h, bodyHtml, footerHtml) {
  return `<div style="width:${w}px;height:${h}px;background:${t.scrim};display:flex;align-items:center;
    justify-content:center;padding:22px">
    <div style="flex:1;height:100%;background:${t.panel};border:1px solid ${t.borderStrong};border-radius:2px;
      box-shadow:0 10px 34px ${t.shadow};display:flex;flex-direction:column;overflow:hidden">
      <div style="display:flex;align-items:center;gap:10px;padding:14px 16px 12px;border-bottom:1px solid ${t.border}">
        <div class="disp" style="font-size:20px;line-height:1.1;flex:1">${title}</div>
        <span class="icobtn">${ic('plus', 14, t.fgMuted)}</span>
      </div>
      <div style="flex:1;min-height:0;overflow:hidden">${bodyHtml}</div>
      <div style="display:flex;align-items:center;gap:8px;padding:12px 16px;border-top:1px solid ${t.border};
        background:${t.bg}">${footerHtml}</div>
    </div>
  </div>`;
}

const CANDIDATES = [
  ['92', '214,880', '−56.2%', '0.914', '0.71', '318', false, 'Over max bytes'],
  ['86', '178,442', '−63.6%', '0.882', '0.98', '301', false, 'Over max bytes'],
  ['80', '152,118', '−69.0%', '0.851', '1.24', '294', false, 'Over max bytes'],
  ['78', '149,554', '−69.6%', '0.844', '1.31', '290', true, ''],
  ['76', '151,002', '−69.3%', '0.839', '1.35', '292', false, 'Over max bytes'],
  ['72', '138,610', '−71.8%', '0.826', '1.48', '286', true, ''],
  ['66', '121,344', '−75.3%', '0.802', '1.71', '281', true, ''],
  ['60', '104,908', '−78.6%', '0.771', '2.06', '277', false, 'Below min score'],
];

export function optimizeDialog(t, w = 920, h = 660) {
  const constraint = (label, value, unit) => `<div style="display:flex;flex-direction:column;gap:4px">
    <span class="eyebrow" style="font-size:9.5px">${label}</span>
    <div style="display:flex;align-items:center;gap:5px">
      <span class="num" style="height:26px;min-width:64px">${value}</span>
      <span class="sub">${unit}</span><span class="info"></span>
    </div></div>`;
  const rows = CANDIDATES.map(([q, bytes, sav, s2, ba, ms, meets, why]) => {
    const chosen = q === '78';
    return `<tr style="background:${chosen ? t.selection : 'transparent'}">
      <td class="td mono" style="padding-left:${chosen ? '8px' : '10px'};${chosen ? `border-left:2px solid ${t.accent};` : ''}">${q}</td>
      <td class="td mono">${bytes}</td>
      <td class="td mono" style="color:${t.ok}">${sav}</td>
      <td class="td mono">${s2}</td>
      <td class="td mono">${ba}</td>
      <td class="td mono">${ms}</td>
      <td class="td">${meets
        ? `<span class="chip" style="color:${t.ok};border-color:${t.ok}">Meets</span>`
        : `<span class="chip" style="color:${t.fgMuted}">No &#183; ${why}</span>`}</td>
      <td class="td" style="padding-right:10px">${chosen ? `<span class="chip" style="color:${t.accentFg};background:${t.accent};border-color:${t.accent}">Chosen</span>` : ''}</td>
    </tr>`;
  }).join('');
  const body = `<div style="height:100%;display:flex;flex-direction:column">
    <div style="display:flex;align-items:flex-end;gap:22px;padding:14px 16px 14px;border-bottom:1px solid ${t.border}">
      ${constraint('Max bytes', '150', 'KB')}
      ${constraint('Min SSIMULACRA2', '0.82', 'higher is better')}
      ${constraint('Work budget', '24', 'encodes')}
      <div style="margin-left:auto;display:flex;align-items:center;gap:8px">
        <span class="chip" style="color:${t.ok};border-color:${t.ok}">Feasible</span>
        <span class="sub">24 of 24 used</span>
      </div>
    </div>
    <div style="flex:1;overflow:hidden;padding:10px 6px 0">
      <table style="width:100%;border-collapse:collapse">
        <thead><tr>
          <th class="th" style="padding-left:10px">Quality<div class="sub" style="font-weight:400;letter-spacing:0;text-transform:none;font-size:10px">parameter</div></th>
          <th class="th">Bytes</th><th class="th">Saving</th>
          <th class="th">SSIMULACRA2<div class="sub" style="font-weight:400;letter-spacing:0;text-transform:none;font-size:10px">higher is better</div></th>
          <th class="th">Butteraugli<div class="sub" style="font-weight:400;letter-spacing:0;text-transform:none;font-size:10px">lower is better</div></th>
          <th class="th">Time<div class="sub" style="font-weight:400;letter-spacing:0;text-transform:none;font-size:10px">ms</div></th>
          <th class="th">Constraints</th><th class="th"></th>
        </tr></thead>
        <tbody>${rows}</tbody>
      </table>
      <div style="display:flex;align-items:center;gap:8px;padding:12px 10px 0">
        <span class="sub">Scores: full image &#183; SSIMULACRA2 2.1 &#183; Butteraugli 1.9</span>
        <span style="margin-left:auto;display:flex;align-items:center;gap:5px">
          <span class="sub">2 notes</span>${ic('chevronR', 12, t.fgSubtle)}</span>
      </div>
    </div>
  </div>`;
  const footer = `<span class="sub">Applies to 1 selected item</span>
    <span class="btn" style="margin-left:auto">Cancel</span>
    <span class="btn btn-primary">Apply these settings</span>`;
  return dialogFrame(t, 'Optimize to Target', w, h, body, footer);
}

const ENGINES = [
  ['libwebp', '1.4.0', 'BSD-3-Clause', 'ok', 'Available'],
  ['libjpeg-turbo', '3.0.3', 'IJG / BSD', 'ok', 'Available'],
  ['jpegli', '0.11.0', 'BSD-3-Clause', 'ok', 'Available'],
  ['libavif + aom', '1.1.1 / 3.9.0', 'BSD-2-Clause', 'ok', 'Available'],
  ['libheif + libde265', '1.18.2 / 1.0.15', 'LGPL-3.0', 'warn', 'Decode only &#183; encoder gated'],
  ['oxipng', '9.1.2', 'MIT', 'ok', 'Available'],
  ['libvips', '8.15.3', 'LGPL-2.1', 'ok', 'Available'],
  ['Little CMS', '2.16', 'MIT', 'ok', 'Available'],
  ['libjxl', '—', 'BSD-3-Clause', 'err', 'Not in this build &#183; no prebuilt bundle'],
];

const MATRIX = [
  ['WebP', ['—', '—', 'yes', 'yes', 'yes']],
  ['JPEG', ['yes', 'yes', '—', 'yes', 'yes']],
  ['PNG', ['yes', '—', 'yes', 'yes', '—']],
  ['AVIF', ['—', '—', 'yes', 'yes', 'yes']],
  ['HEIC', ['—', '—', 'gate', 'gate', 'gate']],
  ['TIFF', ['yes', '—', 'yes', '—', '—']],
];

export function capabilitiesDialog(t, w = 920, h = 660) {
  const mark = (v) => v === 'yes'
    ? `<span style="display:inline-block;width:9px;height:9px;background:${t.fg}"></span>`
    : v === 'gate'
      ? `<span style="display:inline-block;width:9px;height:9px;border:1.25px solid ${t.warn};background:repeating-linear-gradient(45deg,${t.warn} 0 1px,transparent 1px 3px)"></span>`
      : `<span style="color:${t.fgSubtle}">&#8212;</span>`;
  const engineRows = ENGINES.map(([n, v, lic, kind, note]) => {
    const col = kind === 'ok' ? t.ok : kind === 'warn' ? t.warn : t.err;
    return `<tr>
      <td class="td" style="padding-left:10px;font-weight:500">${n}</td>
      <td class="td mono" style="color:${t.fgMuted}">${v}</td>
      <td class="td sub">${lic}</td>
      <td class="td"><span class="nar" style="display:inline-flex;align-items:center;gap:5px;font-size:10.5px;
        font-weight:500;letter-spacing:.05em;text-transform:uppercase;color:${col}">
        <span style="width:7px;height:7px;background:${col}"></span>${note}</span></td>
    </tr>`;
  }).join('');
  const body = `<div style="height:100%;display:flex;overflow:hidden">
    <div style="flex:1;min-width:0;border-right:1px solid ${t.border};display:flex;flex-direction:column">
      <div class="eyebrow" style="padding:11px 10px 6px">Engines</div>
      <table style="width:100%;border-collapse:collapse">
        <thead><tr><th class="th" style="padding-left:10px">Engine</th><th class="th">Version</th>
          <th class="th">Licence</th><th class="th">Availability</th></tr></thead>
        <tbody>${engineRows}</tbody>
      </table>
      <div style="margin-top:auto;padding:10px;border-top:1px solid ${t.border}">
        <div class="eyebrow" style="margin-bottom:6px">Resource limits</div>
        <div style="display:flex;gap:18px">
          <span class="lbl">Worker memory <span class="mono val">2,048 MB</span></span>
          <span class="lbl">Max pixels <span class="mono val">400,000,000</span></span>
          <span class="lbl">Threads <span class="mono val">8</span></span>
        </div>
      </div>
    </div>
    <div style="width:392px;flex:none;display:flex;flex-direction:column">
      <div class="eyebrow" style="padding:11px 12px 6px">Contract matrix</div>
      <table style="width:100%;border-collapse:collapse">
        <thead><tr><th class="th" style="padding-left:12px">Format</th>
          ${[1, 2, 3, 4, 5].map((n) => `<th class="th mono" style="text-align:center;padding:0 0 5px">${n}</th>`).join('')}
        </tr></thead>
        <tbody>${MATRIX.map(([f, vals]) => `<tr>
          <td class="td" style="padding-left:12px;font-weight:500">${f}</td>
          ${vals.map((v) => `<td class="td" style="text-align:center">${mark(v)}</td>`).join('')}
        </tr>`).join('')}</tbody>
      </table>
      <div style="padding:9px 12px;display:flex;gap:12px;align-items:center">
        <span class="sub">${mark('yes')} supported</span>
        <span class="sub">${mark('gate')} gated</span>
        <span class="sub">&#8212; not offered</span>
      </div>
      <div style="margin-top:auto;padding:10px 12px;border-top:1px solid ${t.border}">
        <div class="eyebrow" style="margin-bottom:6px">Gates</div>
        <div style="display:flex;align-items:flex-start;gap:7px;padding:7px 8px;border-left:2px solid ${t.warn};background:${t.bg}">
          <span style="width:8px;height:8px;flex:none;margin-top:3px;background:${t.warn};clip-path:polygon(50% 0,100% 100%,0 100%)"></span>
          <div>
            <div style="font-size:11.5px">HEIC encode &#183; gated</div>
            <div class="sub" style="margin-top:2px">Requires a licensed HEVC encoder;
              set <span class="mono">DO_HEIC_ENCODE=1</span> once one is installed.</div>
          </div>
        </div>
      </div>
    </div>
  </div>`;
  const footer = `<span class="sub">Probed at launch &#183; do-worker 0.4.2</span>
    <span class="btn" style="margin-left:auto">Copy report</span>
    <span class="btn btn-primary">Close</span>`;
  return dialogFrame(t, 'Codec Capabilities', w, h, body, footer);
}

// ------------------------------------------------- compact layout (900 x 600)
export function compactWindow(t, w = 900, h = 600, themed = false) {
  const tab = (l, active) => `<div style="display:flex;align-items:center;gap:6px;height:33px;padding:0 12px;
    font-size:12px;color:${active ? t.fg : t.fgMuted};font-weight:${active ? 500 : 400};
    border-bottom:2px solid ${active ? t.accent : 'transparent'}">${l}</div>`;
  const imgW = 560, imgH = Math.round(imgW * 520 / 800);
  return `<div ${themed ? 'data-theme="{{theme}}"' : ''} style="width:${w}px;height:${h}px;display:flex;
    flex-direction:column;background:${t.bg};overflow:hidden">
    <div style="display:flex;align-items:center;height:48px;padding:0 12px;background:${t.panel};
      border-bottom:1px solid ${t.border};gap:8px">
      <div class="disp" style="font-size:19px;letter-spacing:-0.012em">DetailOriented <span style="color:${t.fgMuted}">Pro</span></div>
      <div style="margin-left:auto;display:flex;align-items:center;gap:6px">
        ${previewBadge('exact', t, '149,554 B')}
        ${themed ? themeControl() : `<span class="icobtn" style="width:24px;height:24px">${ic('moon', 13, t.fgMuted)}</span>`}
        <span class="btn btn-primary" style="height:26px;padding:0 11px;font-size:12px">${ic('download', 13, t.accentFg)} Export&#8230;</span>
      </div>
    </div>
    <div style="display:flex;align-items:center;background:${t.panel};border-bottom:1px solid ${t.border};padding:0 6px">
      ${tab('Queue &#183; 82', false)}${tab('Viewer', true)}${tab('Settings &#183; WebP', false)}
      <span class="chip" style="margin-left:auto;margin-right:6px">1 selected</span>
    </div>
    <div style="display:flex;align-items:center;gap:5px;height:34px;padding:0 8px;background:${t.panel};
      border-bottom:1px solid ${t.border}">
      <span class="chip" style="height:24px;font-size:10.5px;color:${t.accentFg};background:${t.accent};border-color:${t.accent}">Split</span>
      <span class="chip" style="height:24px;font-size:10.5px">Side by side</span>
      <span class="chip" style="height:24px;font-size:10.5px">Toggle</span>
      <span class="chip" style="height:24px;font-size:10.5px">Loupe</span>
      <span class="chip" style="height:24px;font-size:10.5px">Difference</span>
      <span style="width:1px;height:16px;background:${t.border};margin:0 3px"></span>
      <span class="mono" style="font-size:11px">100 %</span>
      <span class="icobtn" style="width:24px;height:24px;margin-left:auto">${ic('grid', 12, t.fgMuted)}</span>
      <span class="icobtn" style="width:24px;height:24px">${ic('expand', 12, t.fgMuted)}</span>
    </div>
    <div style="flex:1;position:relative;background:${t.void};display:flex;align-items:center;justify-content:center">
      <div style="position:relative;width:${imgW}px;height:${imgH}px;border:1px solid rgba(0,0,0,.38);overflow:hidden">
        ${scene(imgW, imgH)}
        <div style="position:absolute;top:0;bottom:0;left:50%;width:1px;background:${t.accent}"></div>
        <div style="position:absolute;top:50%;left:50%;transform:translate(-50%,-50%);width:14px;height:14px;
          border-radius:50%;background:${t.bg};border:1.25px solid ${t.accent}"></div>
        <div class="nar" style="position:absolute;bottom:0;left:0;padding:2px 6px;background:${t.bg};
          font-size:9.5px;font-weight:600;letter-spacing:.14em;text-transform:uppercase">Source</div>
        <div class="nar" style="position:absolute;bottom:0;right:0;padding:2px 6px;background:${t.bg};
          font-size:9.5px;font-weight:600;letter-spacing:.14em;text-transform:uppercase">Output</div>
      </div>
    </div>
    <div style="height:38px;flex:none;display:flex;align-items:center;gap:8px;padding:0 10px;
      border-top:1px solid ${t.border};background:${t.panel}">
      <span class="chip" style="height:24px;font-size:10.5px;color:${t.accentFg};background:${t.accent};border-color:${t.accent}">Compression only</span>
      <span class="chip" style="height:24px;font-size:10.5px">Total processing change</span>
      <span class="lbl" style="margin-left:6px">Output</span><span class="mono val">149,554 B</span>
      <span class="chip" style="color:${t.ok};border-color:${t.ok}">Exact</span>
      <span class="mono val" style="color:${t.ok};margin-left:4px">&#8722;69.6 %</span>
      <span class="btn" style="margin-left:auto;height:24px;font-size:11.5px">Preview exact export</span>
    </div>
    ${statusBar(t)}
  </div>`;
}
