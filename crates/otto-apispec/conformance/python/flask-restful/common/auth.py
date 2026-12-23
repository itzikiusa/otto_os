from functools import wraps

from flask import request
from flask_restful import abort


def key_required(func):
    @wraps(func)
    def wrapper(*args, **kwargs):
        if request.headers.get("X-Api-Key") == "letmein":
            return func(*args, **kwargs)
        abort(401, message="key needed")

    return wrapper
