// Single source of truth for branding and URLs. Plain .mjs so build scripts,
// the Astro config, and pages all read the same values.
//
// SITE_URL and BASE_PATH override siteUrl and basePath at build time. Use
// BASE_PATH=/ for a custom domain at the root.

export const site = {
  name: 'oncebitten',
  tagline: 'Correct your coding agent once. Git blocks the repeat.',
  description:
    'oncebitten drafts a lint rule from a correction or a repeated agent mistake. You approve it, and git blocks the next push that repeats it.',
  repoUrl: 'https://github.com/bcmyguest/oncebitten',
  /** Branch that source links in the docs point at. */
  branch: 'main',
  siteUrl: 'https://bcmyguest.github.io',
  basePath: '/oncebitten/',
};
