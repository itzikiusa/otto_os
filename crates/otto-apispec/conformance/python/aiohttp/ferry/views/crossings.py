from aiohttp import web

from ..middlewares import login_required

CROSSING = {"id": 1, "pier": "North", "minutes": 25, "price": 4.5, "cars": True, "stops": [{"name": "Buoy"}]}


async def list_crossings(request):
    limit = int(request.query.get("limit", "10"))
    pier = request.rel_url.query.get("pier", "North")
    return web.json_response([{**CROSSING, "pier": pier}] * min(limit, 2))


@login_required
async def create_crossing(request):
    data = await request.json()
    return web.json_response({**CROSSING, "id": 2, "pier": data["pier"], "minutes": data.get("minutes", 30)}, status=201)


async def get_crossing(request):
    crossing_id = int(request.match_info["crossing_id"])
    if crossing_id == 0:
        raise web.HTTPNotFound()
    return web.json_response({**CROSSING, "id": crossing_id})


async def change_crossing(request):
    data = await request.json()
    return web.json_response({"id": int(request.match_info["crossing_id"]), "price": data["price"]})


async def delete_crossing(request):
    raise web.HTTPNoContent()


async def put_photo(request):
    data = await request.post()
    photo = data["photo"]
    return web.json_response({"name": photo.filename, "caption": data.get("caption", "")})


async def read_file(request):
    return web.Response(text=request.match_info["path"])


async def report(request):
    return web.json_response({"report": True})


async def between(request):
    return web.json_response({"from": request.match_info["origin"], "to": request.match_info["target"]})


class ScheduleView(web.View):
    async def get(self):
        day = self.request.query.get("day")
        return web.json_response({"day": day})

    async def post(self):
        form = await self.request.post()
        return web.json_response({"day": form["day"]}, status=201)


async def live(request):
    ws = web.WebSocketResponse()
    await ws.prepare(request)
    await ws.close()
    return ws
