from pyramid.authorization import ACLHelper, Allow, Authenticated
from pyramid.httpexceptions import HTTPUnauthorized
from pyramid.view import forbidden_view_config


class MuseumSecurityPolicy:
    def identity(self, request):
        if request.headers.get("Authorization") == "Bearer letmein":
            return {"name": "kim"}
        return None

    def authenticated_userid(self, request):
        identity = self.identity(request)
        return identity and identity["name"]

    def permits(self, request, context, permission):
        principals = [Authenticated] if self.identity(request) else []
        return ACLHelper().permits(context, principals, permission)

    def remember(self, request, userid, **kw):
        return []

    def forget(self, request, **kw):
        return []


class StaffOnly:
    """The root factory of the routes that need a login."""

    __acl__ = [(Allow, Authenticated, ("view", "edit"))]

    def __init__(self, request):
        self.request = request


@forbidden_view_config()
def forbidden(request):
    return HTTPUnauthorized(json={"error": "login needed"})
