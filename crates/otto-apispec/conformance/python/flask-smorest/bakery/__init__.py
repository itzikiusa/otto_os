import os

from flask import Flask, jsonify
from flask_smorest import Api

from .extensions import RecipeCodeConverter
from .ovens import blp as ovens_blp
from .recipes import blp as recipes_blp
from .shop import build_shop

api = Api()


class Config:
    API_TITLE = "Bakery"
    API_VERSION = "v1"
    OPENAPI_VERSION = "3.0.3"
    OPENAPI_URL_PREFIX = "/docs"
    API_SPEC_OPTIONS = {"components": {"securitySchemes": {"bearer": {"type": "http", "scheme": "bearer"}}}}


def create_app():
    app = Flask(__name__)
    app.config.from_object(Config)
    api.init_app(app)
    app.url_map.converters["recipe"] = RecipeCodeConverter
    api.register_converter(RecipeCodeConverter, lambda c: {"type": "string"})
    api.register_blueprint(recipes_blp)
    api.register_blueprint(ovens_blp, url_prefix="/api/ovens")
    api.register_blueprint(build_shop(), url_prefix="/api/shop")

    # Outside of the documented part.
    @app.get("/healthz")
    def health():
        return "ok"

    @app.post(os.environ["APP_HOOK_PATH"])
    def hook():
        return jsonify(received=True)

    return app
