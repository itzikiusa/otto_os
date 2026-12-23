export default defineEventHandler(async (event) => {
  const form = await readFormData(event);
  const cover = form.get('cover') as File;
  return { name: cover.name, note: form.get('note') };
});
