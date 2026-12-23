"""Class-based views, registered with the helper from the Flask documentation."""
from flask import jsonify, request
from flask.views import MethodView, View

from .auth import login_required

BOATS = {"sloops": "Sloop", "ketches": "Ketch"}


class ItemAPI(MethodView):
    init_every_request = False

    def __init__(self, model):
        self.model = model

    def get(self, id):
        return jsonify({"id": id, "model": self.model})

    def patch(self, id):
        changes = request.get_json(silent=False)
        return jsonify({"id": id, "name": changes.get("name")})

    def delete(self, id):
        return "", 204


class GroupAPI(MethodView):
    decorators = [login_required]

    def __init__(self, model):
        self.model = model

    def get(self):
        return jsonify([{"id": 1, "model": self.model}])

    def post(self):
        return jsonify({"id": 2, "name": request.json["name"]}), 201


class Counter(View):
    methods = ["GET", "POST"]

    def __init__(self, what="boats"):
        self.what = what

    def dispatch_request(self):
        return {"what": self.what, "count": 3}


def register_api(app, model, name):
    item = ItemAPI.as_view(f"{name}-item", model)
    group = GroupAPI.as_view(f"{name}-group", model)
    app.add_url_rule(f"/{name}/<int:id>", view_func=item)
    app.add_url_rule(f"/{name}/", view_func=group)


def register_boats(app):
    register_api(app, "Sloop", "sloops")
    register_api(app, "Ketch", "ketches")
    app.add_url_rule("/count", view_func=Counter.as_view("count"))
    app.add_url_rule("/count/masts", view_func=Counter.as_view("count_masts", what="masts"), methods=["GET"])
