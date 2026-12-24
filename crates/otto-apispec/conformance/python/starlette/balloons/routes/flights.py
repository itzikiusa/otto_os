"""Function endpoints in a table of their own."""
from starlette.authentication import requires
from starlette.exceptions import HTTPException
from starlette.responses import JSONResponse, Response
from starlette.routing import Route

FLIGHT = {"id": 1, "name": "Dawn", "mass": 2.5, "landed": False, "sensors": ["gps"]}


async def list_flights(request):
    limit = int(request.query_params.get("limit", 10))
    region = request.query_params.get("region")
    return JSONResponse([{**FLIGHT, "region": region}] * min(limit, 2))


@requires("authenticated")
async def create_flight(request):
    body = await request.json()
    return JSONResponse({**FLIGHT, "id": 2, "name": body["name"], "mass": body.get("mass", 1.5)}, status_code=201)


async def get_flight(request):
    flight_id = request.path_params["flight_id"]
    if flight_id == 0:
        raise HTTPException(status_code=404, detail="no such flight")
    return JSONResponse({**FLIGHT, "id": flight_id})


@requires(["authenticated", "admin"], status_code=401)
async def delete_flight(request):
    return Response(status_code=204)


async def upload_log(request):
    async with request.form() as form:
        log = form["log"]
        return JSONResponse({"name": log.filename, "note": form.get("note", "")}, status_code=201)


async def session(request):
    return JSONResponse({"theme": request.cookies.get("theme"), "trace": request.headers.get("x-trace-id", "none")})


routes = [
    Route("/", list_flights, methods=["GET"]),
    Route("/", create_flight, methods=["POST"]),
    Route("/session", session),
    Route("/{flight_id:int}", get_flight, name="detail"),
    Route("/{flight_id:int}", delete_flight, methods=["DELETE"]),
    Route("/{flight_id:int}/log", upload_log, methods=["POST"]),
]
