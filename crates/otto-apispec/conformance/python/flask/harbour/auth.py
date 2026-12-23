from functools import wraps

from flask import jsonify, request


def login_required(view):
    @wraps(view)
    def wrapped(*args, **kwargs):
        if request.headers.get("Authorization") != "Bearer letmein":
            response = jsonify(error="login needed")
            response.status_code = 401
            response.headers["WWW-Authenticate"] = "Bearer"
            return response
        return view(*args, **kwargs)

    return wrapped
