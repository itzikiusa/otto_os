from functools import wraps

from bottle import HTTPError, request


def login_required(callback):
    @wraps(callback)
    def wrapper(*args, **kwargs):
        if request.get_header("Authorization") != "Bearer letmein":
            return HTTPError(401, "login needed", **{"WWW-Authenticate": "Bearer"})
        return callback(*args, **kwargs)

    return wrapper


def key_plugin(callback):
    """A plugin that is installed for a whole application."""

    def wrapper(*args, **kwargs):
        if request.headers.get("X-Api-Key") != "letmein":
            raise HTTPError(401, "key needed")
        return callback(*args, **kwargs)

    return wrapper
