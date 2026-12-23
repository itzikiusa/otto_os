from tornado.httpserver import HTTPServer
from tornado.routing import HostMatches, PathMatches, Rule, RuleRouter
from tornado.web import Application, RequestHandler

from .app import make_app


class PartnerStock(RequestHandler):
    def get(self):
        self.write({"stones": 4})


partner_app = Application([
    (r"/partner/stock", PartnerStock),
])


def make_server():
    router = RuleRouter([
        Rule(PathMatches("/partner.*"), partner_app),
        Rule(PathMatches("/.*"), make_app()),
    ])
    return HTTPServer(router), router
