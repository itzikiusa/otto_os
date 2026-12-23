import json

import falcon


def require_login(req, resp, resource, params):
    if req.auth != "Bearer letmein":
        raise falcon.HTTPUnauthorized(title="Login needed")


class CrossingResource:
    def on_get(self, req, resp):
        resp.media = [{"id": 1, "from": req.params.get("from", "Oslo"), "cars": 40}]

    @falcon.before(require_login)
    def on_post(self, req, resp):
        doc = json.load(req.bounded_stream)
        resp.text = json.dumps({"id": 2, "from": doc["from"], "cars": doc["cars"]})
        resp.status = falcon.HTTP_201

    def on_get_one(self, req, resp, crossing_id):
        resp.media = {"id": crossing_id, "cars": 40}

    def on_delete_one(self, req, resp, crossing_id):
        resp.status = falcon.HTTP_204


class TicketResource:
    def on_put(self, req, resp, crossing_id, number):
        resp.media = {"crossing": crossing_id, "number": number, "name": req.media.get("name")}


class HookResource:
    def on_post(self, req, resp):
        resp.status = falcon.HTTP_202
