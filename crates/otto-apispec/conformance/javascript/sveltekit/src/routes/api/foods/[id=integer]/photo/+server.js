import { json } from '@sveltejs/kit';

/** @type {import('./$types').RequestHandler} */
export async function PUT({ request }) {
  const form = await request.formData();
  const photo = form.get('photo');
  return json({ name: photo.name, note: form.get('note') });
}
