export async function PUT(request: Request) {
  const form = await request.formData();
  const photo = form.get('photo') as File;
  return Response.json({ name: photo.name, note: form.get('note') });
}
