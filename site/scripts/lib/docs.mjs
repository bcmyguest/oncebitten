// Turns repository docs/*.md into Starlight pages: drops the H1 (Starlight
// renders the title), rewrites relative links, and adds frontmatter. Pure
// functions; the filesystem work lives in sync.mjs.
import { posix } from 'node:path';

/**
 * Every docs page, in sidebar order, published under /docs/. `slug: ''` is the
 * docs overview; the product page at / is src/pages/index.astro. `label` is the
 * sidebar text when it differs from `title`.
 */
export const PAGES = [
  {
    slug: '',
    source: 'docs/index.md',
    group: 'Start',
    title: 'oncebitten documentation',
    label: 'Overview',
    description: 'How oncebitten captures a mistake, drafts and proves a rule, and enforces it. Commands, rule format and settings.',
  },
  {
    slug: 'install',
    source: 'docs/install.md',
    group: 'Start',
    title: 'Install',
    description: 'Agent plugins, install scripts, CI and releases.',
  },
  {
    slug: 'capture',
    source: 'docs/capture.md',
    group: 'Learn from mistakes',
    title: 'Signal capture',
    description: 'Signals, host support and hook install.',
  },
  {
    slug: 'evidence',
    source: 'docs/evidence.md',
    group: 'Learn from mistakes',
    title: 'Evidence',
    description: 'Clusters, independent counts, provenance and rejections.',
  },
  {
    slug: 'triage',
    source: 'docs/triage.md',
    group: 'Learn from mistakes',
    title: 'Triage',
    description: 'One-shot host verdicts on an evidence cluster, hooks-off proof and host support.',
  },
  {
    slug: 'proposals',
    source: 'docs/proposals.md',
    group: 'Learn from mistakes',
    title: 'Proposals',
    description: 'Rules triage drafts, their proofs, and accepting or rejecting them.',
  },
  {
    slug: 'review-comments',
    source: 'docs/review-comments.md',
    group: 'Learn from mistakes',
    title: 'Review comments',
    description: 'Recurring review comment themes as evidence and rule proposals.',
  },
  {
    slug: 'corrections',
    source: 'docs/corrections.md',
    group: 'Learn from mistakes',
    title: 'Corrections',
    description: 'Corrections mined from commit history as evidence and rule proposals.',
  },
  {
    slug: 'suggest',
    source: 'docs/suggest.md',
    group: 'Learn from mistakes',
    title: 'Suggest',
    description: 'A read-only agent proposes rules for written guidance no rule enforces.',
  },
  {
    slug: 'rules',
    source: 'docs/rules.md',
    group: 'Write rules',
    title: 'Rules',
    description: 'Rule format, ids, overrides, lockfile, replay and commands.',
  },
  {
    slug: 'steer',
    source: 'docs/steer.md',
    group: 'Write rules',
    title: 'Steer rules',
    description: 'Guidance and denials for lessons git cannot see, per-host support.',
  },
  {
    slug: 'lifecycle',
    source: 'docs/lifecycle.md',
    group: 'Write rules',
    title: 'Rule lifecycle',
    description: 'Exceptions, retire and rollback.',
  },
  {
    slug: 'gate',
    source: 'docs/gate.md',
    group: 'Enforce',
    title: 'Gate',
    description: 'The pre-push and pull request gate, proofs and the baseline.',
  },
  {
    slug: 'lsp',
    source: 'docs/lsp.md',
    group: 'Enforce',
    title: 'Live rule checks',
    description: 'Rule findings back to the agent after each edit: the post-edit hook and the opt-in language server.',
  },
  {
    slug: 'configuration',
    source: 'docs/configuration.md',
    group: 'Reference',
    title: 'Configuration',
    description: 'Settings, precedence and the files they come from.',
  },
  {
    slug: 'doctor',
    source: 'docs/doctor.md',
    group: 'Reference',
    title: 'Doctor',
    description: 'Read-only checks of the installation and the repository.',
  },
  {
    slug: 'stats',
    source: 'docs/stats.md',
    group: 'Reference',
    title: 'Stats',
    description: 'The capture-to-rule funnel per mistake class, read-only.',
  },
  {
    slug: 'roadmap',
    source: 'docs/roadmap.md',
    group: 'Project',
    title: 'Roadmap',
    description: 'Milestones, build steps and their status.',
  },
];

/**
 * Replace text segments outside fenced code and inline code with fn(segment).
 * @param {string} md
 * @param {(s: string) => string} fn
 */
export function mapProse(md, fn) {
  const lines = md.split('\n');
  const out = [];
  let fence = null;
  let buf = [];
  const flush = () => {
    if (!buf.length) return;
    // Mask inline code spans so links inside them stay literal, while a code
    // span inside link text still survives the rewrite.
    const spans = [];
    const masked = buf.join('\n').replace(/(`+)[^`\n]*?\1/g, (m) => `\u0000${spans.push(m) - 1}\u0000`);
    out.push(fn(masked).replace(/\u0000(\d+)\u0000/g, (_m, i) => spans[Number(i)]));
    buf = [];
  };
  for (const line of lines) {
    const f = /^\s*(`{3,}|~{3,})/.exec(line);
    if (f) {
      if (fence === null) {
        flush();
        fence = f[1][0];
        out.push(line);
      } else if (f[1][0] === fence) {
        out.push(line);
        fence = null;
      } else out.push(line);
    } else if (fence !== null) out.push(line);
    else buf.push(line);
  }
  flush();
  return out.join('\n');
}

/**
 * Rewrite relative Markdown links.
 *  - a link to another published doc becomes a site-relative page link
 *  - any other existing repository path becomes a GitHub blob/tree URL
 *  - a link to a missing path throws, so a broken link fails the build
 *
 * @param {string} md
 * @param {object} ctx
 * @param {string} ctx.sourcePath repo-relative path of the source file, e.g. docs/a.md
 * @param {Map<string, string>} ctx.published repo-relative source path -> slug ('' is the docs overview)
 * @param {(repoPath: string) => 'file' | 'dir' | null} ctx.kindOf
 * @param {string} ctx.repoUrl
 * @param {string} ctx.branch
 * @param {string} [ctx.toRoot] relative path from the page to the docs root: '../' for /docs/slug/, './' for the overview
 */
export function rewriteLinks(md, { sourcePath, published, kindOf, repoUrl, branch, toRoot = '../' }) {
  const dir = posix.dirname(sourcePath);
  return mapProse(md, (prose) =>
    prose.replace(/(!?)\[([^\]]*)\]\(([^)\s]+)((?:\s+"[^"]*")?)\)/g, (whole, bang, text, href, title) => {
      if (/^(?:[a-z][a-z0-9+.-]*:|#|\/\/)/i.test(href)) return whole;
      if (href.startsWith('/')) return whole;
      const [pathPart, hash = ''] = href.split(/#(.*)/s);
      const decoded = decodeURI(pathPart);
      const target = posix.normalize(posix.join(dir, decoded));
      if (target.startsWith('..')) throw new Error(`${sourcePath}: link "${href}" leaves the repository`);
      const slug = published.get(target);
      if (slug !== undefined) return `${bang}[${text}](${toRoot}${slug ? `${slug}/` : ''}${hash ? `#${hash}` : ''}${title})`;
      const kind = kindOf(target);
      if (!kind) throw new Error(`${sourcePath}: link "${href}" points to ${target}, which does not exist`);
      const where = `${repoUrl}/${kind === 'dir' ? 'tree' : 'blob'}/${branch}/${target.replace(/\/$/, '')}`;
      return `${bang}[${text}](${where}${hash ? `#${hash}` : ''}${title})`;
    }),
  );
}

/**
 * Point relative `media/...` URLs in HTML attributes (src, srcset, poster) at
 * the copy the build publishes under `basePath`, so they resolve from any page depth.
 * @param {string} md
 * @param {string} basePath e.g. /oncebitten/
 */
export function localizeMedia(md, basePath) {
  const base = basePath.replace(/\/?$/, '/');
  return md.replace(/\b(src|srcset|poster)="(?:\.\/)?media\//g, `$1="${base}media/`);
}

const PICTURE = /<picture>\s*<source media="\(prefers-color-scheme: dark\)" srcset="([^"]+)"\s*\/?>\s*<img src="([^"]+)" alt="([^"]*)"[^>]*?\/?>\s*<\/picture>/g;
const PLAIN_IMG = /<img src="([^"]+)" alt="([^"]*)"[^>]*?\/?>/g;
const CENTERED = /<p align="center">\n([\s\S]*?)\n<\/p>/g;
const CAPTION = /<sub>([\s\S]*?)<\/sub>/;

/** Figure class from what it shows: benchmark chart, wide overview, animation, side-by-side pair. */
function figureKind(src, count) {
  if (count > 1) return 'pair';
  if (/\/media\/(?:contextbench|termbench)-/.test(src)) return 'chart';
  if (/-wide\.png$/.test(src)) return 'wide';
  if (/\.gif$/.test(src)) return 'animation';
  return 'plain';
}

/**
 * Turn GitHub-style figures into the site's figures.
 *
 * - A light/dark `<picture>` becomes the theme-toggled duo (`sc-diagram-duo`); a plain `<img>` stays one image.
 * - `<p align="center">` (GitHub's centering) holding pictures or images, and an optional `<sub>` caption,
 *   becomes `<figure class="sc-figure sc-figure--<kind>">` with a `<figcaption>`. A block holding a
 *   `<video>` stays as written, so its `<img>` fallback does not replace the video.
 * - A bare `<picture>` outside such a paragraph becomes an uncaptioned figure. Other pictures are left alone.
 * @param {string} md
 */
export function pictureToDuo(md) {
  const duo = (dark, light, alt) =>
    `<div class="sc-diagram-duo">\n<img class="sc-diagram-light" src="${light}" alt="${alt}" />\n<img class="sc-diagram-dark" src="${dark}" alt="${alt}" />\n</div>`;
  const figure = (items, caption) =>
    [`<figure class="sc-figure sc-figure--${figureKind(items[0].src, items.length)}">`, ...items.map((i) => i.html), ...(caption ? [`<figcaption>${caption.trim()}</figcaption>`] : []), '</figure>'].join('\n');

  const centered = md.replace(CENTERED, (whole, inner) => {
    if (/<video\b/.test(inner)) return whole;
    const items = [];
    const rest = inner.replace(PICTURE, (_m, dark, light, alt) => {
      items.push({ src: light, html: duo(dark, light, alt) });
      return '';
    });
    for (const [, src, alt] of rest.matchAll(PLAIN_IMG)) items.push({ src, html: `<img class="sc-figure-img" src="${src}" alt="${alt}" />` });
    if (!items.length) return whole;
    return figure(items, CAPTION.exec(rest)?.[1]);
  });
  return centered.replace(PICTURE, (_m, dark, light, alt) => figure([{ src: light, html: duo(dark, light, alt) }]));
}

/** Drop the leading H1; Starlight renders the title from frontmatter. */
export function stripH1(md) {
  return md.replace(/^\s*#\s+.+\n+/, '');
}

/** Quote a scalar for YAML frontmatter. */
export function yamlString(s) {
  return JSON.stringify(s);
}

/**
 * @param {{ title: string, description: string }} meta
 * @param {string} body
 */
export function withFrontmatter({ title, description }, body) {
  return `---\ntitle: ${yamlString(title)}\ndescription: ${yamlString(description)}\n---\n\n${body.trim()}\n`;
}
