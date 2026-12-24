type Handler<C> = (request: Request, context: C) => Promise<Response> | Response;

export function withLogin<C>(handler: Handler<C>): Handler<C> {
  return (request, context) => {
    if (request.headers.get('authorization') !== 'Bearer letmein') {
      return Response.json({ error: 'login needed' }, { status: 401, headers: { 'www-authenticate': 'Bearer' } });
    }
    return handler(request, context);
  };
}
