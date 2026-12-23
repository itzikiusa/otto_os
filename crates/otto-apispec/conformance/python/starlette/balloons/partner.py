from starlette.applications import Starlette
from starlette.responses import JSONResponse, Response
from starlette.routing import Route


async def stock(request):
    return JSONResponse({"balloons": 4})


async def reserve(request):
    return Response(status_code=204)


partner = Starlette(routes=[
    Route("/stock", stock),
    Route("/stock/{sku}/reserve", reserve, methods=["POST"]),
])
