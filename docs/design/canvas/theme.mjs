// Light/dark as one live artboard: tokens become CSS custom properties, and the header's
// System / Light / Dark control flips them. Contract §2 — system default with a manual override.
import { light, dark } from './build.mjs';

const KEBAB = {
  bg: 'bg', panel: 'panel', elev: 'elev', fg: 'fg', fgMuted: 'fg-muted', fgSubtle: 'fg-subtle',
  border: 'border', borderStrong: 'border-strong', accent: 'accent', accentFg: 'accent-fg',
  ok: 'ok', warn: 'warn', err: 'err', track: 'track', selection: 'selection', shadow: 'shadow',
  void: 'canvas-void', check1: 'check-1', check2: 'check-2', scrim: 'scrim',
};

// Token-shaped object whose every value is a var() reference, so one attribute switches theme.
export const V = new Proxy({}, {
  get(_t, k) {
    if (k === 'name') return 'themed';
    if (!(k in KEBAB)) return `var(--${String(k)})`;
    return `var(--${KEBAB[k]})`;
  },
});

const block = (t) => Object.entries(KEBAB).map(([k, name]) => `--${name}:${t[k]};`).join('');

export function themeVars() {
  return `
:root,[data-theme="light"]{${block(light)}}
[data-theme="dark"]{${block(dark)}}
body{background:${light.bg}}
body:has([data-theme="dark"]){background:${dark.bg}}
`;
}

// Header theme control: three states, the selected one drawn in ink.
export function themeControl() {
  const seg = (label, hole, handler) =>
    `<span onClick="{{${handler}}}" style="{{${hole}}}">${label}</span>`;
  return `<span style="display:inline-flex;border:1px solid var(--border-strong);border-radius:2px;overflow:hidden">
    ${seg('System', 'segSystem', 'pickSystem')}${seg('Light', 'segLight', 'pickLight')}${seg('Dark', 'segDark', 'pickDark')}
  </span>`;
}

export const THEME_SCRIPT = `<script data-dc-script data-props='{"theme":{"editor":"enum","options":["system","light","dark"],"default":"light","section":"Theme"},"$preview":{"width":1440,"height":900}}'>
class Component extends DCLogic {
  renderVals() {
    const pick = (this.state && this.state.theme) || this.props.theme || 'light';
    const resolved = pick === 'system' ? 'light' : pick;
    const base = 'display:flex;align-items:center;height:24px;padding:0 9px;font-size:11px;' +
      'font-family:Archivo,sans-serif;cursor:pointer;';
    const seg = (k, last) => base +
      (k === pick
        ? 'background:var(--accent);color:var(--accent-fg);font-weight:500;'
        : 'background:var(--panel);color:var(--fg-muted);') +
      (last ? '' : 'border-right:1px solid var(--border-strong);');
    return {
      theme: resolved,
      segSystem: seg('system'), segLight: seg('light'), segDark: seg('dark', true),
      pickSystem: () => this.setState({ theme: 'system' }),
      pickLight: () => this.setState({ theme: 'light' }),
      pickDark: () => this.setState({ theme: 'dark' }),
    };
  }
}
</script>`;

export const THEME_SCRIPT_DARK = THEME_SCRIPT.replace('"default":"light"', '"default":"dark"');
export const THEME_SCRIPT_COMPACT = THEME_SCRIPT
  .replace('"width":1440,"height":900', '"width":900,"height":600');
export const THEME_SCRIPT_COMPACT_DARK = THEME_SCRIPT_COMPACT.replace('"default":"light"', '"default":"dark"');

import { page } from './build.mjs';
export function pageThemed(body, script) {
  const doc = page(V, body, themeVars());
  return doc.replace('</x-dc>', '</x-dc>\n' + script);
}
