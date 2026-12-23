import type { APIRoute, GetStaticPaths } from 'astro';
import { docName, orderedDocs } from '../lib/docs';

// Plain Markdown copy of each docs page for agents: /docs/<slug>.md, and the older /<slug>.md.
export const getStaticPaths: GetStaticPaths = async () =>
  (await orderedDocs()).flatMap((d) => [`docs/${docName(d)}`, docName(d)].map((path) => ({ params: { path }, props: { d } })));

export const GET: APIRoute = ({ props }) => {
  const { d } = props as { d: Awaited<ReturnType<typeof orderedDocs>>[number] };
  const text = `# ${d.data.title}\n\n${d.data.description ?? ''}\n\n${(d.body ?? '').trim()}\n`;
  return new Response(text, { headers: { 'Content-Type': 'text/markdown; charset=utf-8' } });
};
