from tornado.web import RequestHandler


class LazyHandler(RequestHandler):
    def get(self):
        self.write({"lazy": True})

    def options(self):
        self.set_status(204)
