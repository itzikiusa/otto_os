from django.http import HttpResponse, JsonResponse
from django.shortcuts import redirect
from django.views.decorators.http import require_POST
from ninja import Cookie, Header, NinjaAPI, P, Query, Schema, Status
from ninja.responses import codes_4xx
from ninja.streaming import JSONL, SSE

from bands.api import router as bands_router

from .security import AuthBearer, HeaderKey, QueryKey

api = NinjaAPI(title="Festival", version="1.0.0")


class Message(Schema):
    message: str


class Token(Schema):
    token: str
    minutes: int = 30


class Login(Schema):
    username: str
    password: str


class Progress(Schema):
    step: int
    message: str


class Webhook(Schema):
    id: int


class Filters(Schema):
    limit: int = 100
    genre: str | None = None
    tags: list[str] = []


@api.get("/ping")
def ping(request):
    return {"status": "ok"}


@api.get("/plain", include_in_schema=False)
def plain(request):
    return HttpResponse("some data", content_type="text/plain")


@api.get("/old-path", deprecated=True, summary="Moved")
def moved(request):
    return redirect("/api/ping")


@api.api_operation(["POST", "PATCH"], "/tasks/{task_id}")
def upsert_task(request, task_id: int):
    return {"task_id": task_id}


@api.api_operation(["HEAD", "OPTIONS"], "/tasks")
def tasks_meta(request):
    return {}


# Converters of Django in the path.
@api.get("/slots/{int:slot}/{uuid:guest}")
def slot(request, slot: int, guest: str):
    return {"slot": slot, "guest": guest}


@api.get("/documents/{path:value}")
def document(request, value: str):
    return {"value": value}


@api.post("/login", response={200: Token, 401: Message, codes_4xx: Message}, auth=None, tags=["login"])
def login(request, credentials: Login):
    if credentials.password != "letmein":
        return Status(401, {"message": "Unauthorized"})
    return Status(200, {"token": "xyz"})


@api.get("/search")
def search(request, filters: Query[Filters], q: str, page: Query[int] = 1):
    return {"q": q, "page": page, **filters.model_dump()}


@api.get("/agent", operation_id="agent")
def agent(request, trace: Header[str, P(alias="X-Trace-Id")], theme: Cookie[str | None] = None):
    """What the client says

    about itself.
    """
    return {"trace": trace, "theme": theme}


@api.get("/progress", response=SSE[Progress])
def progress(request):
    yield {"step": 1, "message": "one"}


@api.get("/export", response=JSONL[Progress])
def export(request):
    yield {"step": 1, "message": "one"}


@api.get("/two-keys", auth=[QueryKey(), HeaderKey()])
def two_keys(request) -> dict:
    return {"auth": request.auth}


@api.webhook("ticket.sold")
class TicketSold(Webhook):
    price: float


api.add_router("/bands/", bands_router)
api.add_router("/fees", "bands.fees.router")
api.add_router("/stages/{stage_id}", "stages.api.router", auth=AuthBearer())
api.add_router("/v2/stages/{stage_id}", "stages.api.router", url_name_prefix="v2", tags=["v2"])


@api.exception_handler(KeyError)
def on_key_error(request, exc):
    return api.create_response(request, {"message": "missing"}, status=404)


@require_POST
def received(request):
    return JsonResponse({"received": True})
