from aiohttp import web

routes = web.RouteTableDef()
BOATS = "/boats"


@routes.get(BOATS)
async def list_boats(request: web.Request) -> web.Response:
    theme = request.cookies.get("theme")
    trace = request.headers.get("X-Trace-Id", "none")
    return web.json_response({"boats": ["Ada"], "theme": theme, "trace": trace})


@routes.get("/boats/{name}")
@routes.get("/ships/{name}")
async def show(request):
    return web.json_response({"name": request.match_info["name"]})


@routes.route("PUT", "/boats/{name}")
async def rename(request):
    body = await request.json()
    return web.json_response({"name": body["name"]})


@routes.view("/boats/{name}/crew")
class CrewView(web.View):
    async def get(self):
        return web.json_response([{"name": "Kim"}])

    async def delete(self):
        return web.Response(status=204)


routes.static("/plans", "public")
