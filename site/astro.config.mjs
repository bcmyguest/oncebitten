import { existsSync, readFileSync } from 'node:fs';
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { site as brand } from './src/site.config.mjs';

// SITE_URL / BASE_PATH let one build target either host:
//   GitHub Pages project site (default): SITE_URL=https://bcmyguest.github.io BASE_PATH=/oncebitten/
//   Custom domain at the root:           SITE_URL=https://your.domain BASE_PATH=/
const siteUrl = process.env.SITE_URL || brand.siteUrl;
const basePath = process.env.BASE_PATH || brand.basePath;

// The sidebar follows the pages scripts/sync.mjs generated.
const docsJson = new URL('./src/generated/docs.json', import.meta.url);
if (!existsSync(docsJson)) throw new Error('src/generated/docs.json is missing: run `pnpm sync` (or `pnpm build`, which does).');
/** @type {{ slug: string, group: string, label: string }[]} */
const pages = JSON.parse(readFileSync(docsJson, 'utf8'));
const groups = [...new Set(pages.map((p) => p.group))];
const sidebar = groups.map((label) => ({
  label,
  items: pages.filter((p) => p.group === label).map((p) => ({ label: p.label, slug: p.slug ? `docs/${p.slug}` : 'docs' })),
}));

export default defineConfig({
  site: siteUrl,
  base: basePath,
  trailingSlash: 'ignore',
  integrations: [
    starlight({
      title: brand.name,
      description: brand.description,
      favicon: '/favicon.svg',
      head: [
        { tag: 'meta', attrs: { property: 'og:image', content: new URL(`${basePath.replace(/\/?$/, '/')}og.png`, siteUrl).href } },
        { tag: 'meta', attrs: { property: 'og:image:alt', content: `${brand.name}, a cookie with a bite taken out. ${brand.tagline}` } },
      ],
      logo: { light: '../docs/media/icon.svg', dark: '../docs/media/icon-dark.svg', alt: '' },
      customCss: ['@fontsource/dm-sans/400.css', '@fontsource/dm-sans/600.css', '@fontsource/jetbrains-mono/400.css', './src/styles/tokens.css', './src/styles/docs.css'],
      components: { SocialIcons: './src/components/SocialIcons.astro' },
      social: [{ icon: 'github', label: 'Source repository', href: brand.repoUrl }],
      sidebar,
      // Plain code panels: no imitation window bar on shell samples.
      expressiveCode: { defaultProps: { frame: 'none' } },
      routeMiddleware: './src/routeData.ts',
      lastUpdated: false,
      pagination: true,
    }),
  ],
});
