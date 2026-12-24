import os

from pyramid.config import Configurator

from .security import MuseumSecurityPolicy

API = "/api"


def main(global_config, **settings):
    """The function that a deployment file points at."""
    with Configurator(settings=settings) as config:
        config.set_security_policy(MuseumSecurityPolicy())
        config.add_directive("add_page", add_page)
        config.include(".routes")
        config.include("museum.shop", route_prefix="/shop")
        config.include(api_routes, route_prefix=API + "/v1")
        config.add_static_view(name="static", path="museum:static")
        config.add_static_view("guides", "static", cache_max_age=3600)
        config.add_route("hook", os.environ["APP_HOOK_PATH"], request_method="POST")
        config.add_route("feed", os.getenv("FEED_PATH", "/feed.xml"))
        config.add_page("visit", "/visit")
        for hall in ("east", "west"):
            config.add_route(f"hall_{hall}", f"/halls/{hall}")
            config.add_view("museum.views.pages.ping", route_name=f"hall_{hall}", renderer="json", request_method="GET")
        config.scan()
    return config.make_wsgi_app()


def api_routes(config):
    config.add_route("exhibits", "/exhibits")
    config.add_route("exhibit", r"/exhibits/{exhibit_id:\d+}")
    config.add_route("photo", r"/exhibits/{exhibit_id:\d+}/photo")
    with config.route_prefix_context("rooms"):
        config.add_route("rooms", "", inherit_slash=True)
        config.add_route("room", "/{room}")


def add_page(config, name, pattern):
    """A directive of our own."""
    from .views.pages import ping

    config.add_route(name, pattern)
    config.add_view(ping, route_name=name, renderer="json", request_method=("GET", "POST"))
