import type { APIContext } from 'astro';
import { absolute, withBase } from './url';

/** Stub page that forwards to a docs page and keeps the #fragment. */
export function movedTo({ params, site }: APIContext): Response {
  const to = withBase(`docs/${params.slug}/`);
  const html = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Moved</title>
<meta name="robots" content="noindex">
<link rel="canonical" href="${absolute(`docs/${params.slug}/`, site)}">
<script>location.replace(${JSON.stringify(to)} + location.hash)</script>
<meta http-equiv="refresh" content="0; url=${to}">
</head><body><a href="${to}">${to}</a></body></html>
`;
  return new Response(html, { headers: { 'Content-Type': 'text/html; charset=utf-8' } });
}
