// Renders public/og.png, the link-preview image, from the logo, src/theme.yml and the tagline.
// Run by hand (`pnpm og`) and commit the PNG; the build does not render. Needs the browser `pnpm diagrams` installs.
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { parse } from 'yaml';
import { site } from '../src/site.config.mjs';

const root = new URL('..', import.meta.url);
const SIZE = { width: 1200, height: 630 };
const { field, 'on-field': ink } = parse(readFileSync(new URL('src/theme.yml', root), 'utf8')).theme.semantic.light;
const logo = readFileSync(new URL('../docs/media/icon.svg', root), 'utf8');
const font = readFileSync(new URL('node_modules/@fontsource/dm-sans/files/dm-sans-latin-700-normal.woff2', root)).toString('base64');
const html = `<style>
@font-face { font-family: 'DM Sans'; font-weight: 700; src: url(data:font/woff2;base64,${font}); }
body { margin: 0; display: grid; grid-template-columns: 1fr 380px; column-gap: 48px; align-items: center; height: 630px; padding: 0 72px; box-sizing: border-box; background: ${field}; color: ${ink}; font: 700 62px/1.08 'DM Sans'; letter-spacing: -0.03em; }
p { margin: 0 0 40px; font-size: 40px; }
span { display: block; text-wrap: balance; }
svg { width: 380px; }
svg path { fill: ${ink}; }
</style><div><p>${site.name}</p>${site.tagline.split(/(?<=\.) /).map((s) => `<span>${s}</span>`).join('')}</div>${logo}`;

const puppeteer = createRequire(import.meta.resolve('@mermaid-js/mermaid-cli'))('puppeteer').default;
// Ubuntu 23.10+ blocks Chrome's user-namespace sandbox; the page holds only this repo's files.
const browser = await puppeteer.launch({ headless: 'shell', args: ['--no-sandbox'] });
const page = await browser.newPage();
await page.setViewport(SIZE);
await page.setContent(html);
await page.evaluate(() => document.fonts.ready.then(() => undefined));
await page.screenshot({ path: fileURLToPath(new URL('public/og.png', root)) });
await browser.close();
