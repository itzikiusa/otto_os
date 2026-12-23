import os
from uuid import UUID

from sanic import Sanic, empty, file, html, json, redirect, text
from sanic.response import ResponseStream

from .admin import admin_group, v1, v2
from .api import api

app = Sanic("Kennel")


@app.route("/")
async def index(request):
    return html("<h1>Kennel</h1>")


@app.get("/healthz", name="health")
async def health(request):
    return text("ok")


@app.route("/echo", methods=["POST", "PUT"])
async def echo(request):
    return json({"method": request.method})


@app.head("/probe")
async def probe(request):
    return empty()


@app.options("/probe")
async def probe_options(request):
    return empty()


# Several addresses for one handler.
@app.get("/walks")
@app.get("/strolls", name="strolls")
async def walks(request):
    return json({"walks": 2})


# A type from the signature of the handler, and the kinds of parameters.
@app.get("/chips/<chip_id>")
async def chip(request, chip_id: UUID):
    return json({"id": str(chip_id)})


@app.get("/weights/<kilos:float>")
async def weight(request, kilos: float):
    return json({"kilos": kilos})


@app.get("/breeds/<breed:alpha>")
async def breed(request, breed: str):
    return json({"breed": breed})


@app.get("/days/<day:ymd>")
async def day(request, day):
    return json({"day": day.isoformat()})


@app.get("/maybe/<word:strorempty>")
async def maybe(request, word: str):
    return json({"word": word})


@app.get("/documents/<rest:path>")
async def document(request, rest: str):
    return json({"rest": rest})


@app.get("/pictures/<name:ext>")
async def picture(request, name: str, ext: str):
    return json({"name": name, "ext": ext})


@app.get("/scans/<number=int:ext=jpg|png>")
async def scan(request, number: int, ext: str):
    return json({"number": number, "ext": ext})


@app.get(r"/dates/<date:[12]\d{3}-\d{2}>")
async def month(request, date: str):
    return json({"date": date})


@app.get(r"/images/<image_id:(?P<image_id>\d+)\.jpg>")
async def image(request, image_id: str):
    return json({"image": image_id})


@app.get(r"/labels/<label:([a-z]{3}).txt>")
async def label(request, label: str):
    return json({"label": label})


@app.get("/exact/", strict_slashes=True)
async def exact(request):
    return json({"exact": True})


@app.get("/text", version=1)
def text_one(request):
    return text("Version 1")


@app.get("/text", version=2, version_prefix="/api/v")
def text_two(request):
    return text("Version 2")


@app.get("/rates", host="partners.example")
async def rates(request):
    return json({"rate": 3.5})


@app.get("/session")
async def session(request):
    return json({"theme": request.cookies.get("theme"), "trace": request.headers.get("x-trace-id", "none")})


@app.post("/bookings")
async def book(request):
    guest = request.form.get("guest")
    return json({"guest": guest}, 201)


@app.get("/stream")
async def stream(request):
    response = await request.respond(content_type="text/csv")
    await response.send("id\n1\n")
    await response.eof()


@app.get("/moved")
async def moved(request):
    return redirect("/", status=301)


@app.websocket("/live")
async def live(request, ws):
    await ws.close()


async def ping(request):
    return json({"pong": True})


app.add_route(ping, "/ping")
app.add_route(ping, "/ping-many", methods=["POST", "PATCH"], name="ping_many")
app.add_route(ping, os.environ["APP_HOOK_PATH"], methods=["POST"], name="hook")
app.add_route(ping, os.getenv("FEED_PATH", "/feed.xml"), name="feed")
for kind in ("puppies", "seniors"):
    app.add_route(ping, f"/groups/{kind}", name=f"group_{kind}")

app.static("/assets/", "./public/", name="assets")
app.static("/logo", "./public/logo.txt", name="logo")
app.blueprint(api)
app.blueprint(admin_group)
app.blueprint([v1, v2])
