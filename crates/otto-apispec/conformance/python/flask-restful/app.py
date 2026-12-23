import os

from flask import Blueprint, Flask
from flask_restful import Api, Resource

from common.auth import key_required
from resources import telescopes
from resources.nights import Night, NightList
from resources.uploads import Plate

VERSION = "v1"

app = Flask(__name__)
api = Api(app)


@api.resource("/", "/hello")
class Hello(Resource):
    def get(self):
        return {"hello": "stars"}


class Ping(Resource):
    def get(self):
        return "pong"

    def head(self):
        return "", 200


class Keeper(Resource):
    method_decorators = {"post": [key_required]}

    def get(self, keeper_id):
        return {"id": keeper_id, "name": "Kim"}, 200, {"X-Origin": "observatory"}

    def post(self, keeper_id):
        return {"id": keeper_id}, 201


api.add_resource(Ping, "/ping")
api.add_resource(Keeper, "/keepers/<string:keeper_id>", endpoint="keeper")
api.add_resource(NightList, "/nights")
api.add_resource(Night, "/nights/<int:night_id>", "/logbook/<int:night_id>", endpoint="night_ep")
api.add_resource(Ping, os.environ["APP_HOOK_PATH"], endpoint="hook")
api.add_resource(Ping, os.getenv("FEED_PATH", "/feed.xml"), endpoint="feed")

for part in ("lens", "mirror"):
    api.add_resource(Ping, f"/parts/{part}", endpoint=f"part_{part}")

# An Api on a blueprint, with a prefix of its own.
api_bp = Blueprint("api", __name__)
api_v1 = Api(api_bp, prefix="/observatory")
telescopes.initialize_routes(api_v1)
api_v1.add_resource(Plate, "/plates/<path:folder>", resource_class_kwargs={"store": "archive"})
app.register_blueprint(api_bp, url_prefix=f"/api/{VERSION}")

# init_app after the resources.
late = Api(prefix="/late")
late.add_resource(Ping, "/ping", endpoint="late_ping")
late.init_app(app)

if __name__ == "__main__":
    app.run(debug=True)
