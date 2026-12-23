from aiohttp import web

from .middlewares import key_middleware

routes = web.RouteTableDef()


@routes.get("/users/{name}")
async def user(request):
    return web.json_response({"name": request.match_info["name"], "active": True})


@routes.delete("/cache")
async def drop_cache(request):
    return web.Response(status=204)


def make_admin():
    admin = web.Application(middlewares=[key_middleware])
    admin.add_routes(routes)
    jobs = web.Application()
    jobs.router.add_post("/{job_id}/retry", retry)
    admin.add_subapp("/jobs", jobs)
    return admin


async def retry(request):
    return web.json_response({"job": request.match_info["job_id"]}, status=202)
