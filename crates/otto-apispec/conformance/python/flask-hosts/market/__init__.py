import os

from flask import Blueprint, Flask, jsonify, request

from .shop import shop

HOST = os.environ.get("MARKET_HOST", "market.example.test")

admin = Blueprint("admin", __name__, url_prefix="/admin")


@admin.before_request
def need_login():
    if request.headers.get("Authorization") != "Bearer letmein":
        return jsonify(error="login needed"), 401


@admin.get("/stalls", host=f"admin.{HOST}")
def stalls():
    return jsonify([{"id": 1, "name": "Cheese"}])


def create_app():
    app = Flask(__name__, host_matching=True, static_host=HOST)

    @app.route("/", host=HOST)
    def front():
        return "market"

    @app.route("/stand", host="<seller>." + HOST)
    def seller_front(seller):
        return jsonify(seller=seller)

    @app.route("/offers", host=f"api.{HOST}", methods=["GET", "POST"])
    def offers():
        if request.method == "POST":
            return jsonify(price=request.json["price"]), 201
        return jsonify([{"price": 2.5}])

    app.add_url_rule("/offers/<int:offer_id>", view_func=lambda offer_id: jsonify(id=offer_id), endpoint="offer", host=f"api.{HOST}")
    app.add_url_rule(os.environ["APP_HOOK_PATH"], "hook", lambda: ("", 204), methods=["POST"], host=HOST)
    app.register_blueprint(admin)
    app.register_blueprint(shop, url_prefix="/shops")
    return app
