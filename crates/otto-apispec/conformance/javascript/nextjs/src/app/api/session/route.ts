// Both methods come from one function.
async function handler(request: Request) {
  return Response.json({ method: request.method });
}

export { handler as GET, handler as POST };
