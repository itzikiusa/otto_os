export async function GET(request, { params }) {
  const { team, member } = await params;
  return Response.json({ team, member });
}
