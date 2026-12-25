// Renders the link-preview images (public/og.png, ../docs/media/social.png for GitHub) and the README picture
// from the logo, src/theme.yml and the tagline.
// Run by hand (`pnpm og`) and commit the PNGs; the build does not render. Needs the browser `pnpm diagrams` installs.
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import { parse } from 'yaml';
import { site } from '../src/site.config.mjs';

const root = new URL('..', import.meta.url);
const { field, 'on-field': ink } = parse(readFileSync(new URL('src/theme.yml', root), 'utf8')).theme.semantic.light;
const logo = readFileSync(new URL('../docs/media/icon.svg', root), 'utf8');
const face = (family, weight, file) => {
  const data = readFileSync(new URL(`node_modules/@fontsource/${file}.woff2`, root)).toString('base64');
  return `@font-face { font-family: '${family}'; font-weight: ${weight}; src: url(data:font/woff2;base64,${data}); }`;
};
const sans = face('DM Sans', 700, 'dm-sans/files/dm-sans-latin-700-normal');
const mono = face('JetBrains Mono', 700, 'jetbrains-mono/files/jetbrains-mono-latin-700-normal');

const card = `<style>
${sans}
body { margin: 0; display: grid; grid-template-columns: 1fr 380px; column-gap: 48px; align-items: center; height: 100vh; padding: 0 72px; box-sizing: border-box; background: ${field}; color: ${ink}; font: 700 62px/1.08 'DM Sans'; letter-spacing: -0.03em; }
p { margin: 0 0 40px; font-size: 40px; }
span { display: block; text-wrap: balance; }
svg { width: 380px; }
svg path { fill: ${ink}; }
</style><div><p>${site.name}</p>${site.tagline.split(/(?<=\.) /).map((s) => `<span>${s}</span>`).join('')}</div>${logo}`;

const refusal = `<style>
${sans}
${mono}
body { margin: 0; display: grid; grid-template-rows: 1fr 236px; height: 100vh; background: ${field}; color: ${ink}; font: 700 52px/1.16 'DM Sans'; letter-spacing: -0.02em; }
section { display: grid; grid-template-columns: 232px 1fr; row-gap: 44px; align-content: center; align-items: baseline; padding: 0 64px; }
b { font-size: 36px; }
code { font: 700 47px/1.2 'JetBrains Mono'; letter-spacing: -0.04em; white-space: nowrap; }
footer { display: grid; grid-template-columns: 184px 1fr; column-gap: 48px; align-items: center; padding: 0 64px; background: ${ink}; color: ${field}; }
footer p { margin: 0; }
svg { width: 172px; }
svg path { fill: ${field}; }
</style><section><b>You, once</b><span>Never use <code>git push --force</code>,<br>use <code>git push --force-with-lease</code></span>
<b>Agent, later</b><code>git push --force origin main</code></section>
<footer>${logo}<p>Refused. Never use <code>git push --force</code>,<br>use <code>git push --force-with-lease</code></p></footer>`;

const images = [
  { file: 'public/og.png', html: card, width: 1200, height: 630 },
  { file: '../docs/media/social.png', html: card, width: 1280, height: 640 },
  { file: '../docs/media/refused.png', html: refusal, width: 1280, height: 620 },
];

const puppeteer = createRequire(import.meta.resolve('@mermaid-js/mermaid-cli'))('puppeteer').default;
// Ubuntu 23.10+ blocks Chrome's user-namespace sandbox; the page holds only this repo's files.
const browser = await puppeteer.launch({ headless: 'shell', args: ['--no-sandbox'] });
const page = await browser.newPage();
for (const { file, html, width, height } of images) {
  await page.setViewport({ width, height });
  await page.setContent(html);
  await page.evaluate(() => document.fonts.ready.then(() => undefined));
  await page.screenshot({ path: fileURLToPath(new URL(file, root)) });
}
await browser.close();
