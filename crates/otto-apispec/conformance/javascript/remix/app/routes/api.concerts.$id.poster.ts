import { json, type ActionFunctionArgs } from '@remix-run/node';

export async function action({ request }: ActionFunctionArgs) {
  if (request.method === 'PUT') {
    const form = await request.formData();
    const poster = form.get('poster') as File;
    return json({ name: poster.name, note: form.get('note') });
  }
  throw new Response(null, { status: 405 });
}
