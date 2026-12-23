import type { APIRoute, GetStaticPaths } from 'astro';
import { docName, orderedDocs } from '../../lib/docs';
import { movedTo } from '../../lib/moved';

// The docs lived at /<slug>/ until the product page took over /.
export const getStaticPaths: GetStaticPaths = async () =>
  (await orderedDocs()).filter((d) => d.id !== 'docs').map((d) => ({ params: { slug: docName(d) } }));

export const GET: APIRoute = movedTo;
