import os

from flask import Flask, Response, abort, jsonify, redirect, render_template_string, request, url_for
from werkzeug.middleware.dispatcher import DispatcherMiddleware

from . import crew
from .admin import admin
from .berths import bp as berths_bp
from .boats import register_boats
from .converters import DockCodeConverter, ListConverter
from .guide import guide
from .partner import partner_app
from .tables import register_tables

API = "/api"


def create_app(config=None):
    app = Flask(__name__, subdomain_matching=True)
    app.config.from_mapping(SERVER_NAME=os.environ.get("SERVER_NAME", "localhost:5000"))
    app.config.from_mapping(config or {})
    app.url_map.converters["dock"] = DockCodeConverter
    app.url_map.converters["list"] = ListConverter

    @app.route("/")
    def index():
        return "<h1>Harbour</h1>"

    @app.get("/healthz")
    def health():
        return Response("ok", mimetype="text/plain")

    @app.route("/echo", methods=["GET", "POST"])
    def echo():
        if request.method == "POST":
            return {"sent": True}, 201
        return {"sent": False}

    # Several rules for one view, one of them with a default.
    @app.route("/tides", defaults={"day": 1})
    @app.route("/tides/<int:day>")
    def tides(day):
        return jsonify(day=day, high="06:12", low=0.4)

    # Every built-in converter.
    @app.get("/files/<path:filename>")
    def read_file(filename):
        return {"filename": filename}

    @app.get("/depth/<float:metres>")
    def depth(metres):
        return {"metres": metres}

    @app.get("/permits/<uuid:permit_id>")
    def permit(permit_id):
        return {"id": str(permit_id)}

    @app.get("/zones/<any(north, south):zone>")
    def zone(zone):
        return {"zone": zone}

    @app.get("/codes/<string(length=3):code>")
    def code(code):
        return {"code": code}

    @app.get("/slots/<int(min=1, max=40):slot>")
    def slot(slot):
        return {"slot": slot}

    # Own converters and two of them in one segment.
    @app.get("/docks/<dock:dock>/moorings/<list:numbers>")
    def moorings(dock, numbers):
        return {"dock": dock, "numbers": numbers}

    @app.get("/ferries/<origin>-<target>")
    def ferry(origin, target):
        return {"origin": origin, "target": target}

    @app.put("/buoys/<int:buoy_id>")
    @app.patch("/buoys/<int:buoy_id>")
    def buoy(buoy_id):
        body = request.get_json()
        return {"id": buoy_id, "colour": body["colour"]}

    @app.delete("/buoys/<int:buoy_id>")
    def drop_buoy(buoy_id):
        if buoy_id == 0:
            abort(404)
        return "", 204

    @app.route("/probe", methods=["HEAD"])
    def probe():
        return "", 200

    @app.route("/preflight", methods=["OPTIONS"], provide_automatic_options=False)
    def probe_options():
        return "", 204, {"Allow": "HEAD"}

    @app.get("/notices/", strict_slashes=False)
    def notices():
        return render_template_string("<ul></ul>")

    @app.get("/moved")
    def moved():
        return redirect(url_for("index"), code=301)

    app.add_url_rule("/old-tides", endpoint="old_tides", redirect_to="/tides")

    def ping():
        return jsonify({"pong": True})

    app.add_url_rule("/ping", view_func=ping)
    app.add_url_rule("/ping", "ping_delete", ping, methods=("DELETE",))
    app.add_url_rule(os.environ["APP_HOOK_PATH"], view_func=ping, methods=["POST"], endpoint="hook")
    app.add_url_rule(os.getenv("FEED_PATH", "/feed.xml"), "feed", ping)

    # An endpoint and its function, connected afterwards.
    app.add_url_rule("/weather", endpoint="weather")

    @app.endpoint("weather")
    def weather():
        return {"wind": 12.5, "calm": False}

    # Only on partners.<server name>.
    @app.route("/rates", subdomain="partners")
    def rates():
        return {"rate": 3.5}

    for name in ("wind", "swell"):
        app.add_url_rule(f"/feeds/{name}", f"feed_{name}", ping)

    app.register_blueprint(berths_bp, url_prefix=f"{API}/v1/berths")
    app.register_blueprint(berths_bp, url_prefix=f"{API}/v2/berths", name="berths_v2")
    app.register_blueprint(admin)
    app.register_blueprint(guide, url_prefix="/<lang_code>/guide")
    crew.init_app(app)
    register_boats(app)
    register_tables(app)

    @app.errorhandler(404)
    def missing(error):
        return {"error": "not found"}, 404

    # Another application below a prefix.
    app.wsgi_app = DispatcherMiddleware(app.wsgi_app, {"/partner": partner_app})
    return app
