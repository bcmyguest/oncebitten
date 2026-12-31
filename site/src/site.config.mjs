// Single source of truth for branding and URLs. Plain .mjs so build scripts,
// the Astro config, and pages all read the same values.
//
// SITE_URL and BASE_PATH override siteUrl and basePath at build time. Use
// BASE_PATH=/ for a custom domain at the root.

export const site = {
  name: 'oncebitten',
  tagline: 'Stop your coding agent from repeating the same mistakes.',
  description:
    'State a rule once, or let oncebitten draft one from your corrections, reverts and repeated failures. You approve it, and your coding agent’s own hook then refuses the command before it runs. It can check code too.',
  repoUrl: 'https://github.com/bcmyguest/oncebitten',
  /** Branch that source links in the docs point at. */
  branch: 'main',
  siteUrl: 'https://bcmyguest.github.io',
  basePath: '/oncebitten/',
};
