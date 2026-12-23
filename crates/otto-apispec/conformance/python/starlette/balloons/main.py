import os

from starlette.applications import Starlette
from starlette.authentication import AuthCredentials, AuthenticationBackend, SimpleUser
from starlette.convertors import register_url_convertor
from starlette.exceptions import HTTPException
from starlette.middleware import Middleware
from starlette.middleware.authentication import AuthenticationMiddleware
from starlette.responses import HTMLResponse, JSONResponse, PlainTextResponse, RedirectResponse, StreamingResponse
from starlette.routing import Host, Mount, Route, Router, WebSocketRoute
from starlette.staticfiles import StaticFiles

from .convertors import DayConvertor
from .partner import partner
from .routes import flights, stations
from .routes.admin import admin_routes

register_url_convertor("day", DayConvertor())

API = "/api"
V1 = f"{API}/v1"


class TokenBackend(AuthenticationBackend):
    async def authenticate(self, conn):
        if conn.headers.get("Authorization") != "Bearer letmein":
            return None
        return AuthCredentials(["authenticated", "admin"]), SimpleUser("kim")


async def homepage(request):
    return HTMLResponse("<h1>Balloons</h1>")


async def health(request):
    return PlainTextResponse("ok")


def echo(request):
    return JSONResponse({"method": request.method})


async def altitude(request):
    return JSONResponse({"metres": request.path_params["metres"]})


async def payload(request):
    return JSONResponse({"id": str(request.path_params["payload_id"])})


async def document(request):
    return JSONResponse({"path": request.path_params["rest_of_path"]})


async def day(request):
    return JSONResponse({"day": request.path_params["day"].isoformat()})


async def launch_window(request):
    return JSONResponse(dict(request.path_params))


async def moved(request):
    return RedirectResponse(url="/", status_code=301)


async def telemetry(request):
    async def lines():
        yield "data: 1\n\n"

    return StreamingResponse(lines(), media_type="text/event-stream")


async def hook(request):
    return JSONResponse({"received": True}, status_code=202)


async def status(request):
    return JSONResponse({"region": request.path_params.get("region", "main"), "open": True})


async def live(websocket):
    await websocket.accept()
    await websocket.close()


def ping(request):
    return JSONResponse({"pong": True})


async def not_found(request, exc):
    return JSONResponse({"error": "not found"}, status_code=404)


routes = [
    Route("/", endpoint=homepage),
    Route("/healthz", health, name="health"),
    Route("/echo", echo, methods=["GET", "POST", "PUT"]),
    Route("/altitude/{metres:float}", altitude),
    Route("/payloads/{payload_id:uuid}", payload),
    Route("/documents/{rest_of_path:path}", document),
    Route("/days/{day:day}", day),
    Route("/windows/{start:int}-{end:int}", launch_window),
    Route("/old", moved),
    Route("/telemetry", telemetry),
    Route(os.environ["APP_HOOK_PATH"], hook, methods=["POST"]),
    Route(os.getenv("FEED_PATH", "/feed.xml"), ping),
    WebSocketRoute("/live", live),
    Mount(V1, routes=[
        Mount("/flights", routes=flights.routes, name="flights"),
        Mount("/stations", app=stations.router),
    ]),
    Mount("/admin", routes=admin_routes),
    Mount("/partner", app=partner, name="partner"),
    Mount("/static", app=StaticFiles(directory="static"), name="static"),
    Host("{region}.stations.example", app=Router(routes=[Route("/regional-status", status)]), name="regional"),
]

for kind in ("helium", "hydrogen"):
    routes.append(Route(f"/gases/{kind}", ping))

app = Starlette(
    routes=routes,
    middleware=[Middleware(AuthenticationMiddleware, backend=TokenBackend())],
    exception_handlers={404: not_found},
)

app.add_route("/late", ping, methods=["DELETE"])
app.mount("/tools", Router([Route("/ping", ping)]))
app.host("www.balloons.example", Router(routes=[Route("/press", status)]), name="main_site")
app.router.routes.append(Route("/last", ping))
