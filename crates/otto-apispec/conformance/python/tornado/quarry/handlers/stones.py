from tornado.web import HTTPError, authenticated

from .base import BaseHandler

STONE = {"id": 1, "name": "Slab", "weight": 12.5, "polished": False, "sizes": [30, 60]}


class StonesHandler(BaseHandler):
    def get(self):
        limit = int(self.get_query_argument("limit", "10"))
        kinds = self.get_arguments("kind")
        self.write({"stones": [STONE] * min(limit, 2), "kinds": kinds})

    @authenticated
    def post(self):
        data = json_body = self.body_json()
        self.set_status(201)
        self.write({**STONE, "id": 2, "name": data["name"], "weight": json_body.get("weight", 1.5)})


class StoneHandler(BaseHandler):
    def get(self, stone_id):
        if stone_id == "0":
            raise HTTPError(404)
        self.write({**STONE, "id": int(stone_id)})

    def put(self, stone_id):
        colour = self.get_body_argument("colour")
        self.write({"id": int(stone_id), "colour": colour})

    @authenticated
    def delete(self, stone_id):
        self.set_status(204)


class PhotoHandler(BaseHandler):
    def post(self, stone_id):
        photo = self.request.files["photo"][0]
        caption = self.get_body_argument("caption", "")
        self.set_status(201)
        self.write({"name": photo["filename"], "caption": caption})
