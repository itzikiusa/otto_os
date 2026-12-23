export default async function Album({ params }: { params: Promise<{ album: string }> }) {
  const { album } = await params;
  return <h1>{album}</h1>;
}
