from litestar.connection import ASGIConnection
from litestar.exceptions import NotAuthorizedException
from litestar.handlers.base import BaseRouteHandler


def bearer_guard(connection: ASGIConnection, _: BaseRouteHandler) -> None:
    if connection.headers.get("Authorization") != "Bearer letmein":
        raise NotAuthorizedException()


def key_guard(connection: ASGIConnection, _: BaseRouteHandler) -> None:
    if connection.headers.get("X-Api-Key") != "letmein":
        raise NotAuthorizedException()
