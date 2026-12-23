from flask import request
from flask_restful import Resource, reqparse

form = reqparse.RequestParser()
form.add_argument("title", location="form", required=True)
form.add_argument("seeing", type=int, location="form")
form.add_argument("X-Trace-Id", location="headers", dest="trace")
form.add_argument("theme", location="cookies")


class Base(Resource):
    def options(self, **kwargs):
        return {"allow": ["GET"]}


class NightList(Base):
    def get(self):
        return [{"id": 1, "title": "Clear"}]

    def post(self):
        args = form.parse_args()
        return {"title": args["title"], "seeing": args["seeing"], "trace": args["trace"], "theme": args["theme"]}, 201


class Night(Base):
    def get(self, night_id):
        return {"id": night_id, "title": "Clear"}

    def put(self, night_id):
        body = request.get_json(force=True)
        return {"id": night_id, "title": body["title"]}
