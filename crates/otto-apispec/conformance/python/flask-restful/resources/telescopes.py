from flask_restful import Resource, abort, fields, inputs, marshal, marshal_with, reqparse

from common.auth import key_required

place_fields = {"lat": fields.Float, "lon": fields.Float}

telescope_fields = {
    "id": fields.Integer,
    "name": fields.String,
    "aperture": fields.Float(attribute="aperture_mm"),
    "active": fields.Boolean(default=True),
    "place": fields.Nested(place_fields),
    "filters": fields.List(fields.String),
}

TELESCOPES = {1: {"id": 1, "name": "Ada", "aperture_mm": 200.5, "place": {"lat": 1.5, "lon": 2.5}, "filters": ["red"]}}

list_parser = reqparse.RequestParser()
list_parser.add_argument("name", type=str, location="args")
list_parser.add_argument("limit", type=inputs.int_range(1, 50), default=10, location="args", help="How many")
list_parser.add_argument("filter", action="append", location="args")

body_parser = reqparse.RequestParser(bundle_errors=True)
body_parser.add_argument("name", type=str, required=True, location="json", help="Name is needed")
body_parser.add_argument("aperture", type=float, location="json", dest="aperture_mm")
body_parser.add_argument("active", type=inputs.boolean, location="json")

patch_parser = body_parser.copy()
patch_parser.replace_argument("name", type=str, required=False, location="json")
patch_parser.remove_argument("active")


class TelescopeList(Resource):
    @marshal_with(telescope_fields)
    def get(self):
        args = list_parser.parse_args()
        found = {**TELESCOPES[1], "name": args["name"] or "Ada", "filters": args["filter"] or ["red"]}
        return [found] * min(args["limit"], 2)

    @key_required
    @marshal_with(telescope_fields, envelope="telescope")
    def post(self):
        args = body_parser.parse_args(strict=False)
        return {"id": 2, **args, "place": None, "filters": []}, 201


class Telescope(Resource):
    decorators = [key_required]

    def get(self, telescope_id):
        if telescope_id == 0:
            abort(404, message=f"Telescope {telescope_id} doesn't exist")
        return marshal({**TELESCOPES[1], "id": telescope_id}, telescope_fields)

    def patch(self, telescope_id):
        args = patch_parser.parse_args()
        return {"id": telescope_id, "name": args["name"], "aperture": args["aperture_mm"]}

    def delete(self, telescope_id):
        return "", 204


def initialize_routes(api):
    api.add_resource(TelescopeList, "/telescopes")
    api.add_resource(Telescope, "/telescopes/<int:telescope_id>")
