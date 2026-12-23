from .base import BaseHandler


class AdminHandler(BaseHandler):
    """Every handler below checks a key before it starts."""

    def prepare(self):
        if self.request.headers.get("X-Api-Key") != "letmein":
            self.set_status(401)
            self.finish({"error": "key needed"})


class CacheHandler(AdminHandler):
    def delete(self, region):
        self.set_status(204)


class SessionHandler(AdminHandler):
    def get(self):
        self.write({"theme": self.get_cookie("theme"), "trace": self.request.headers.get("X-Trace-Id", "none")})

    def patch(self):
        self.write({"changed": True})


admin_routes = [
    (r"/admin/cache/([a-z0-9]+)", CacheHandler),
    (r"/admin/session", SessionHandler),
]
