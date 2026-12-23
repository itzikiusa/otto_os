import os
from datetime import date
from pathlib import Path as FilePath
from uuid import UUID

from litestar import Litestar, MediaType, Request, Response, Router, WebSocket, asgi, delete, get, head, patch, post, route, websocket
from litestar.enums import HttpMethod
from litestar.exceptions import NotFoundException
from litestar.openapi.config import OpenAPIConfig
from litestar.openapi.spec import Components, SecurityScheme
from litestar.response import Redirect, ServerSentEvent, Stream
from litestar.static_files import create_static_files_router
from litestar.types import Receive, Scope, Send

from .controllers.fish import FishController
from .controllers.tanks import TankController, tank_router
from .guards import key_guard

API = "/api"


@get("/", media_type=MediaType.HTML)
async def index() -> str:
    return "<h1>Aquarium</h1>"


@get("/healthz", sync_to_thread=False)
def health() -> str:
    return "ok"


@head("/probe")
async def probe() -> None:
    return None


# Several addresses, one without the value.
@get(["/feedings", "/feedings/{day:date}"])
async def feedings(day: date | None = None) -> dict[str, str]:
    return {"day": str(day)}


@route("/echo", http_method=[HttpMethod.GET, HttpMethod.POST], status_code=200)
async def echo(request: Request) -> dict[str, str]:
    return {"method": request.method}


@get("/chips/{chip_id:uuid}")
async def chip(chip_id: UUID) -> dict[str, UUID]:
    return {"id": chip_id}


@get("/depths/{metres:float}")
async def depth(metres: float) -> dict[str, float]:
    return {"metres": metres}


@get("/documents/{file_path:path}")
async def document(file_path: FilePath) -> dict[str, str]:
    return {"path": str(file_path)}


@get("/old", status_code=301)
async def old() -> Redirect:
    return Redirect(path="/")


@get("/export")
async def export() -> Stream:
    return Stream(iter(["id\n", "1\n"]), media_type="text/csv")


@get("/events")
async def events() -> ServerSentEvent:
    return ServerSentEvent(iter(["one"]))


@get("/hidden", include_in_schema=False)
async def hidden() -> dict[str, bool]:
    return {"hidden": True}


@delete("/cache/{region:str}", guards=[key_guard])
async def drop_cache(region: str) -> None:
    return None


@post("/jobs/{job_id:int}/retry", status_code=202, summary="Try again", tags=["jobs"])
async def retry(job_id: int) -> Response[dict[str, int]]:
    return Response({"job": job_id}, status_code=202)


@patch("/users/{name:str}", deprecated=True)
async def change_user(name: str, data: dict[str, str]) -> dict[str, str]:
    return {"name": name, **data}


async def ping() -> dict[str, bool]:
    return {"pong": True}


@websocket("/live")
async def live(socket: WebSocket) -> None:
    await socket.accept()
    await socket.close()


@asgi("/raw")
async def raw(scope: Scope, receive: Receive, send: Send) -> None:
    await Response({"raw": True}).to_asgi_response(app=None, request=Request(scope))(scope, receive, send)


def not_found(_: Request, exc: NotFoundException) -> Response[dict[str, str]]:
    return Response({"error": "not found"}, status_code=404)


admin_router = Router("/admin", route_handlers=[drop_cache, retry, change_user], guards=[key_guard])
v1 = Router(path=f"{API}/v1", route_handlers=[FishController, tank_router])

app = Litestar(
    route_handlers=[
        index, health, probe, feedings, echo, chip, depth, document, old, export, events, hidden, live, raw,
        admin_router,
        v1,
        Router(path="/api/v2", route_handlers=[TankController]),
        get(os.getenv("FEED_PATH", "/feed.xml"))(ping),
        post(os.environ["APP_HOOK_PATH"])(ping),
        create_static_files_router(path="/assets", directories=["public"]),
    ],
    exception_handlers={NotFoundException: not_found},
    openapi_config=OpenAPIConfig(
        title="Aquarium",
        version="1.0.0",
        components=Components(security_schemes={"BearerToken": SecurityScheme(type="http", scheme="bearer")}),
    ),
)
app.register(get("/late")(ping))
