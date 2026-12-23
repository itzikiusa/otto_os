from starlette.authentication import requires
from starlette.responses import JSONResponse, Response
from starlette.routing import Mount, Route


@requires("admin")
async def drop_cache(request):
    return Response(status_code=204)


@requires("admin")
def jobs(request):
    return JSONResponse([{"id": 1, "state": "done"}])


admin_routes = [
    Route("/cache/{region}", drop_cache, methods=["DELETE"]),
    Mount("/jobs", routes=[Route("/", jobs)]),
]
