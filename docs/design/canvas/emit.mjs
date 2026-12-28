// Writes the .dc.html artboards and canvas.json. Run: node emit.mjs
import { writeFileSync } from 'node:fs';
import { light, dark, page } from './build.mjs';
import { mainWindow, settingsPanel } from './screens.mjs';
import { optimizeDialog, capabilitiesDialog, compactWindow } from './dialogs.mjs';
import { tokenSheet, componentSheet } from './sheets.mjs';
import {
  V, pageThemed, THEME_SCRIPT, THEME_SCRIPT_DARK,
  THEME_SCRIPT_COMPACT, THEME_SCRIPT_COMPACT_DARK,
} from './theme.mjs';

const out = (name, html) => writeFileSync(name, html);

// Themed artboards: the header's System / Light / Dark control actually switches them.
out('Main.dc.html', pageThemed(mainWindow(V, 1440, 900, true), THEME_SCRIPT));
out('MainDark.dc.html', pageThemed(mainWindow(V, 1440, 900, true), THEME_SCRIPT_DARK));
out('Compact.dc.html', pageThemed(compactWindow(V, 900, 600, true), THEME_SCRIPT_COMPACT));
out('CompactDark.dc.html', pageThemed(compactWindow(V, 900, 600, true), THEME_SCRIPT_COMPACT_DARK));

// Static artboards.
out('Optimize.dc.html', page(light, optimizeDialog(light)));
out('Capabilities.dc.html', page(light, capabilitiesDialog(light)));
out('Tokens.dc.html', page(light, tokenSheet(light, dark)));
out('Components.dc.html', page(light, componentSheet(light)));

const canvas = {
  artboards: [
    { file: 'Main.dc.html', x: 0, y: 0, w: 1440, h: 900, title: 'Main window — exact preview', page: 'screens', is_interactive: true },
    { file: 'MainDark.dc.html', x: 1560, y: 0, w: 1440, h: 900, title: 'Main window — dark default', page: 'screens', is_interactive: true },
    { file: 'Optimize.dc.html', x: 0, y: 1080, w: 920, h: 660, title: 'Optimize to Target', page: 'screens' },
    { file: 'Capabilities.dc.html', x: 1020, y: 1080, w: 920, h: 660, title: 'About › Codec Capabilities', page: 'screens' },
    { file: 'Compact.dc.html', x: 2040, y: 1080, w: 900, h: 600, title: '900×600 tabs', page: 'screens', is_interactive: true },
    { file: 'CompactDark.dc.html', x: 3040, y: 1080, w: 900, h: 600, title: '900×600 tabs — dark default', page: 'screens', is_interactive: true },
    { file: 'Tokens.dc.html', x: 0, y: 0, w: 1280, h: 1300, title: 'Token sheet', page: 'system' },
    { file: 'Components.dc.html', x: 1400, y: 0, w: 1280, h: 1620, title: 'Component sheet', page: 'system' },
  ],
  annotations: [
    {
      id: 'note-toggle', x: 0, y: -168, w: 470, page: 'screens',
      text: 'The theme control in the header is live: click System / Light / Dark and the window '
        + 'switches. System resolves to light here. Both main artboards are the same file with a '
        + 'different default, so dark is derived from the same tokens, never redrawn.',
    },
    {
      id: 'note-accent', x: 1560, y: -168, w: 470, page: 'screens',
      text: 'Accent is ink, not a hue — the contract bars an accent that competes with warn/err, '
        + 'so Export and the selected row are both warm iron ink. That leaves all colour for '
        + 'ok / warn / err and for the photograph.',
    },
    {
      id: 'note-photo', x: 2040, y: -168, w: 470, page: 'screens',
      text: 'The photograph is a flat-vector placeholder, not a real image. Export stays visible '
        + 'at 900×600, and so does the approximation badge, which moves into the header.',
    },
    {
      id: 'note-borders', x: 0, y: -168, w: 540, page: 'system',
      text: 'Two border tokens, because the contract sets a 3:1 floor for UI boundaries: '
        + 'border-strong carries every control edge and measures 4.03:1 on panel; border is a '
        + 'decorative rule only. fg-subtle is approved on bg and panel only — on a selected row '
        + 'the path drops to fg-muted, which measures 6.11:1 there.',
    },
  ],
  pages: [
    { id: 'screens', name: 'Screens' },
    { id: 'system', name: 'Tokens & components' },
  ],
  launch: { view: 'canvas', page: 'screens' },
};
writeFileSync('canvas.json', JSON.stringify(canvas, null, 2));

// ---- copy audit: words of static text visible at rest
const words = (html) => html
  .replace(/<svg[\s\S]*?<\/svg>/g, ' ')
  .replace(/<style[\s\S]*?<\/style>/g, ' ')
  .replace(/<script[\s\S]*?<\/script>/g, ' ')
  .replace(/<[^>]+>/g, ' ')
  .replace(/&#\d+;|&[a-z]+;/g, ' ')
  .split(/\s+/).filter((w) => /[A-Za-z]/.test(w));

const s = words(settingsPanel(light));
const m = words(mainWindow(light));
console.log('8 artboards + canvas.json written');
console.log('copy audit — settings panel at rest:', s.length, 'words');
console.log('copy audit — whole main window at rest:', m.length, 'words');
console.log('settings panel text:', s.join(' '));
