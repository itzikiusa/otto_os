import os
from contextlib import asynccontextmanager

from fastapi import APIRouter, Depends, FastAPI, Request
from fastapi.responses import HTMLResponse, JSONResponse, PlainTextResponse, RedirectResponse
from fastapi.staticfiles import StaticFiles

from . import partner
from .deps import api_key, current_user
from .routers import orders_router
from .routers import plants as plants_module
from .routers.media import build_media_router

API = "/api"
V1 = f"{API}/v1"


@asynccontextmanager
async def lifespan(app: FastAPI):
    yield


app = FastAPI(title="Fernhouse", version="1.4.0", lifespan=lifespan)


@app.get("/", response_class=HTMLResponse)
async def home():
    return "<h1>Fernhouse</h1>"


@app.get("/healthz", response_class=PlainTextResponse, tags=["ops"])
def health() -> str:
    return "ok"


@app.head("/healthz", include_in_schema=False)
def health_head():
    return PlainTextResponse("")


@app.api_route("/echo", methods=["GET", "POST", "PUT"])
async def echo(request: Request):
    return {"method": request.method}


@app.options("/preflight", status_code=204)
def preflight() -> None:
    return None


@app.trace("/trace")
def trace():
    return {}


@app.get("/old-home", response_class=RedirectResponse, status_code=308, deprecated=True)
def old_home():
    return "/"


@app.get("/files/{file_path:path}")
def read_file(file_path: str):
    return {"file_path": file_path}


def ping():
    return JSONResponse({"pong": True})


app.add_api_route("/ping", ping, methods=["GET", "DELETE"], name="ping")
app.add_api_route(os.environ["APP_HOOK_PATH"], ping, methods=["POST"])
app.add_api_route(os.getenv("FEED_PATH", "/feed.xml"), ping, methods=["GET"])

app.include_router(plants_module.router, prefix=V1)
app.include_router(orders_router, prefix=V1, dependencies=[Depends(current_user)])
app.include_router(build_media_router("/media"), prefix=V1, tags=["media"])

admin = APIRouter(prefix="/admin", dependencies=[Depends(api_key)])


@admin.delete("/cache/{region}", status_code=204)
def drop_cache(region: str):
    return None


nested = APIRouter(prefix="/jobs")


@nested.post("/{job_id}/retry", status_code=202)
def retry(job_id: int):
    return {"job": job_id}


admin.include_router(nested)
app.include_router(admin)

app.mount("/partner", partner.app)
app.mount("/static", StaticFiles(directory="static"), name="static")


@app.websocket("/ws/{room}")
async def room(websocket, room: str):
    await websocket.accept()


@app.exception_handler(KeyError)
async def missing(request, exc):
    return JSONResponse({"detail": "missing"}, status_code=404)
