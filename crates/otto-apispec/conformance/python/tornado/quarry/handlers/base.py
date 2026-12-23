from tornado.escape import json_decode
from tornado.web import RequestHandler
from tornado.websocket import WebSocketHandler


class BaseHandler(RequestHandler):
    def get_current_user(self):
        if self.request.headers.get("Authorization") == "Bearer letmein":
            return "kim"
        return None

    def body_json(self):
        return json_decode(self.request.body)


class MainHandler(BaseHandler):
    def get(self):
        self.write('<a href="%s">link to story 1</a>' % self.reverse_url("story", "1"))


class HealthHandler(RequestHandler):
    def get(self):
        self.set_header("Content-Type", "text/plain")
        self.finish("ok")


class StoryHandler(RequestHandler):
    def initialize(self, db):
        self.db = db

    def get(self, story_id):
        self.write({"story": int(story_id)})


class BetweenHandler(RequestHandler):
    def get(self, origin, target):
        self.write({"from": origin, "to": target})


class TagHandler(RequestHandler):
    def initialize(self, kind):
        self.kind = kind

    async def get(self, tag):
        self.write({"kind": self.kind, "tag": tag})


class FileHandler(RequestHandler):
    def get(self, path):
        self.write({"path": path})

    def head(self, path):
        self.set_status(200)


class HookHandler(RequestHandler):
    def post(self):
        self.set_status(204)


class LiveHandler(WebSocketHandler):
    def open(self):
        self.close()

    def on_message(self, message):
        pass
