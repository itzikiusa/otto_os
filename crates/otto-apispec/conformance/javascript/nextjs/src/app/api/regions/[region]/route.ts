export const dynamicParams = true;

export async function generateStaticParams() {
  return [{ region: 'north' }];
}

export async function GET(_: Request, { params }: { params: Promise<{ region: string }> }) {
  return Response.json({ region: (await params).region });
}
