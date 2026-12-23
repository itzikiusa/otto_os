"""Nested blueprints from a function."""
from flask_smorest import Blueprint

from .extensions import bearer_required
from .schemas import OrderSchema


def build_shop():
    shop = Blueprint("shop", __name__)
    orders = Blueprint("orders", __name__, url_prefix="/orders")

    @shop.route("/hours")
    @shop.alt_response(200, schema={"type": "object", "properties": {"open": {"type": "string"}}})
    def hours():
        return {"open": "07:00"}

    @orders.route("", methods=["POST"])
    @orders.doc(security=[{"bearer": []}])
    @bearer_required
    @orders.arguments(OrderSchema, location="form")
    @orders.response(202, OrderSchema)
    def order(data):
        return data

    shop.register_blueprint(orders)
    return shop
