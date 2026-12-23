import { json, type ActionFunctionArgs } from '@remix-run/node';

// Whatever is sent: POST, PUT, PATCH and DELETE.
export const action = async ({ request }: ActionFunctionArgs) => {
  const form = await request.formData();
  return json({ guest: form.get('guest') });
};
