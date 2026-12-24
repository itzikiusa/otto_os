from functools import wraps

from sanic import json
from sanic.exceptions import Unauthorized


def protected(wrapped):
    def decorator(f):
        @wraps(f)
        async def decorated_function(*args, **kwargs):
            request = next(a for a in args if hasattr(a, "headers"))
            if request.token != "letmein":
                return json({"error": "login needed"}, 401)
            return await f(*args, **kwargs)

        return decorated_function

    return decorator(wrapped)


async def check_key(request):
    if request.headers.get("x-api-key") != "letmein":
        raise Unauthorized("key needed")
