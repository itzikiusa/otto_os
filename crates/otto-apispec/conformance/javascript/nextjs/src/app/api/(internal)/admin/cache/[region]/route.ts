export async function DELETE(_: Request, ctx: RouteContext<'/api/admin/cache/[region]'>) {
  await ctx.params;
  return new Response(null, { status: 204 });
}
