import os

from bottle import Bottle, HTTPError, HTTPResponse, abort, redirect, request, response, static_file

from . import papers
from .admin import admin
from .sweets import sweets

app = Bottle()
API = "/api"


def list_filter(config):
    """Matches numbers with commas between them."""
    delimiter = config or ","
    regexp = r"\d+(%s\d+)*" % delimiter

    def to_python(match):
        return [int(part) for part in match.split(delimiter)]

    def to_url(numbers):
        return delimiter.join(map(str, numbers))

    return regexp, to_python, to_url


app.router.add_filter("list", list_filter)


@app.route("/")
def index():
    return "<h1>Kiosk</h1>"


@app.route("/healthz", "GET")
def health():
    response.content_type = "text/plain"
    return "ok"


# Two addresses, the second with a value.
@app.route("/hello")
@app.route("/hello/<name>")
def hello(name="Stranger"):
    return {"hello": name}


@app.route(["/hours", "/opening"], method="GET")
def hours():
    return {"open": "07:00"}


@app.route("/echo", method=["POST", "PUT"])
def echo():
    return {"method": request.method}


@app.route("/any", method="ANY")
def anything():
    return {"method": request.method}


@app.get("/shelves/<shelf:int>")
def shelf(shelf):
    return {"shelf": shelf}


@app.get("/prices/<price:float>")
def price(price):
    return {"price": price}


@app.get("/codes/<code:re:[a-z]+>")
def code(code):
    return {"code": code}


@app.get("/files/<filepath:path>")
def read_file(filepath):
    return {"path": filepath}


@app.get("/follow/<ids:list>")
def follow(ids):
    return {"ids": ids}


@app.get("/issues/<year:int>-<month:int>")
def issue(year, month):
    return {"year": year, "month": month}


@app.get("/old-syntax/:word")
def old_syntax(word):
    return {"word": word}


@app.get("/downloads/<filename:path>")
def downloads(filename):
    return static_file(filename, root="public", download=filename)


@app.get("/session")
def session():
    return {"theme": request.get_cookie("theme"), "trace": request.get_header("X-Trace-Id", "none")}


@app.get("/moved")
def moved():
    redirect("/", 301)


@app.get("/gone")
def gone():
    abort(410, "No longer here")


@app.post("/raise")
def raised():
    raise HTTPResponse(status=202, body={"later": True})


@app.route("/probe", method="OPTIONS")
def probe():
    response.status = 204


@app.error(404)
def missing(error):
    response.content_type = "application/json"
    return '{"error": "not found"}'


def ping():
    return {"pong": True}


app.route("/ping", "GET", ping)
app.route("/ping", method="DELETE", callback=ping)
app.route(os.environ["APP_HOOK_PATH"], "POST", ping)
app.route(os.getenv("FEED_PATH", "/feed.xml"), "GET", ping)
for kind in ("cards", "maps"):
    app.route(f"/kinds/{kind}", "GET", ping)

papers.setup(app, API + "/papers")
app.mount("/admin/", admin)
app.merge(sweets)
