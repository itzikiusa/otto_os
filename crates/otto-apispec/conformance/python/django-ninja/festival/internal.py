"""A second API with a login for everything."""
from ninja import NinjaAPI, Router

from .security import BasicAuth, HeaderKey

internal_api = NinjaAPI(version="2.0.0", urls_namespace="internal", auth=HeaderKey(), docs_url=None)
first, second, third = Router(), Router(tags=["second"]), Router(auth=BasicAuth())


@internal_api.delete("/cache/{region}", response={204: None})
def drop_cache(request, region: str):
    return 204, None


@internal_api.get("/open", auth=None)
def open_to_all(request):
    return {"ok": True}


@first.get("/add")
def add_first(request, a: int, b: int):
    return {"result": a + b}


@second.get("/add")
def add_second(request, a: int, b: int):
    return {"result": a + b}


@third.get("/add", auth=HeaderKey())
def add_third(request, a: int, b: int):
    return {"result": a + b}


second.add_router("l3", third)
first.add_router("l2", second)
internal_api.add_router("l1", first)
