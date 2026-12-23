import os
from pathlib import Path

from aiohttp import web

from .admin import make_admin
from .middlewares import error_middleware
from .routes import setup_routes
from .views.boats import routes as boat_routes
from .views.tickets import TicketHandler

PUBLIC = Path(__file__).parent.parent / "public"


async def index(request):
    return web.Response(text="<h1>Ferries</h1>", content_type="text/html")


async def ping(request):
    return web.json_response({"pong": True})


def make_app():
    app = web.Application(middlewares=[error_middleware])

    # Calls on the router.
    app.router.add_get("/", index, name="index")
    app.router.add_route("GET", "/healthz", ping)
    app.router.add_route("*", "/echo", ping)
    app.router.add_post(os.environ["APP_HOOK_PATH"], ping)
    app.router.add_get(os.getenv("FEED_PATH", "/feed.xml"), ping, allow_head=False)
    app.router.add_head("/probe", ping)
    app.router.add_options("/probe", ping)

    # One resource with several routes.
    pier = app.router.add_resource(r"/piers/{pier}", name="pier")
    pier.add_route("GET", ping)
    pier.add_route("DELETE", ping)

    setup_routes(app)

    # Decorators and a class with handlers.
    app.add_routes(boat_routes)
    tickets = TicketHandler(prefix="F")
    app.add_routes([
        web.get("/tickets/{code}", tickets.show),
        web.post("/tickets", tickets.buy),
        web.static("/assets", PUBLIC),
    ])
    app.router.add_static("/downloads/", path=PUBLIC, show_index=True)

    for line in ("north", "south"):
        app.router.add_get(f"/lines/{line}", ping)

    # Applications below a prefix and on another host.
    app.add_subapp("/admin/", make_admin())
    partners = web.Application()
    partners.router.add_get("/rates", ping)
    app.add_domain("partners.example", partners)
    return app
