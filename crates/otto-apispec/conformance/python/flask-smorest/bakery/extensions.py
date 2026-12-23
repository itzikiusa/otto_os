from functools import wraps

from flask import request
from flask_smorest import abort
from werkzeug.routing import BaseConverter


class RecipeCodeConverter(BaseConverter):
    regex = r"[a-z0-9]{1,8}"


def bearer_required(func):
    @wraps(func)
    def wrapper(*args, **kwargs):
        if request.headers.get("Authorization") != "Bearer letmein":
            abort(401, message="login needed")
        return func(*args, **kwargs)

    return wrapper
