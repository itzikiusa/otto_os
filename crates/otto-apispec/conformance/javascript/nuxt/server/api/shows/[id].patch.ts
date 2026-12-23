interface ShowChange {
  title: string;
}

export default defineEventHandler(async (event) => {
  const body = await readBody<ShowChange>(event);
  return { ...show, id: Number(event.context.params!.id), title: body.title };
});
