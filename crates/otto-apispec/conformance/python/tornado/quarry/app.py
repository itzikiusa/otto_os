import os

from tornado.web import Application, ErrorHandler, FallbackHandler, RedirectHandler, StaticFileHandler, URLSpec, url
from tornado.wsgi import WSGIContainer

from .handlers import base, stones
from .handlers.admin import admin_routes

API = r"/api/v1"


def legacy(environ, start_response):
    start_response("200 OK", [("Content-Type", "text/plain")])
    return [b"legacy"]


def make_app():
    handlers = [
        url(r"/", base.MainHandler, name="main"),
        (r"/healthz", base.HealthHandler),
        (r"/story/([0-9]+)", base.StoryHandler, dict(db={}), "story"),
        (r"/between/([^/]+)/and/([^/]+)", base.BetweenHandler),
        URLSpec(r"/tags/(?P<tag>\w+)", base.TagHandler, {"kind": "tag"}, name="tag"),
        (r"/files/(.*)", base.FileHandler),
        (API + r"/stones", stones.StonesHandler),
        (API + r"/stones/(?P<stone_id>[0-9]+)", stones.StoneHandler),
        (rf"{API}/stones/(?P<stone_id>[0-9]+)/photo", stones.PhotoHandler),
        (r"/lazy", "quarry.handlers.lazy.LazyHandler"),
        (r"/downloads/(.*)", StaticFileHandler, {"path": "public"}),
        (r"/old", RedirectHandler, {"url": "/", "permanent": True}),
        (r"/gone", ErrorHandler, {"status_code": 410}),
        (r"/legacy", FallbackHandler, dict(fallback=WSGIContainer(legacy))),
        (r"/live", base.LiveHandler),
        (os.environ["APP_HOOK_PATH"], base.HookHandler),
        (os.getenv("FEED_PATH", "/feed.xml"), base.HealthHandler),
    ]
    handlers += admin_routes
    handlers.extend((rf"/kinds/{kind}", base.HealthHandler) for kind in ("granite", "slate"))

    app = Application(handlers, static_path="static", login_url="/login", cookie_secret="only-for-this-example")
    app.add_handlers(r"partners\.example", [(r"/rates", base.HealthHandler)])
    return app
