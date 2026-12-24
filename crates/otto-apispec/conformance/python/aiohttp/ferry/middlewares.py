from functools import wraps

from aiohttp import web


@web.middleware
async def error_middleware(request, handler):
    try:
        return await handler(request)
    except web.HTTPNotFound:
        return web.json_response({"error": "not found"}, status=404)


@web.middleware
async def key_middleware(request, handler):
    if request.headers.get("X-Api-Key") != "letmein":
        raise web.HTTPUnauthorized()
    return await handler(request)


def login_required(handler):
    @wraps(handler)
    async def wrapped(request):
        if request.headers.get("Authorization") != "Bearer letmein":
            raise web.HTTPUnauthorized(headers={"WWW-Authenticate": "Bearer"})
        return await handler(request)

    return wrapped
