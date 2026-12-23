"""Class endpoints on a router."""
from starlette.endpoints import HTTPEndpoint
from starlette.responses import JSONResponse, Response
from starlette.routing import Route, Router


class Stations(HTTPEndpoint):
    async def get(self, request):
        return JSONResponse({"stations": [{"code": "N1"}]})

    async def post(self, request):
        form = await request.form()
        return JSONResponse({"code": form["code"]}, status_code=201)


class Station(HTTPEndpoint):
    async def get(self, request):
        return JSONResponse({"code": request.path_params["code"]})

    async def put(self, request):
        data = await request.json()
        return JSONResponse({"code": request.path_params["code"], "height": data["height"]})

    async def delete(self, request):
        return Response(status_code=204)


router = Router(routes=[
    Route("/", Stations),
    Route("/{code}", Station),
])
