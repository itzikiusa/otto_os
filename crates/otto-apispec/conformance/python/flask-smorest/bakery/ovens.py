"""Function views; the prefix is given where the blueprint is registered."""
from flask_smorest import Blueprint

from .schemas import OvenSchema, ThemeSchema, TraceSchema

blp = Blueprint("ovens", __name__, description="Ovens")


@blp.route("/")
@blp.response(200, OvenSchema(many=True))
def list_ovens():
    """All ovens"""
    return [{"number": 1, "heat": 220}]


@blp.route("/<int:number>/heat", methods=["PUT"])
@blp.arguments(OvenSchema(only=("heat",)), as_kwargs=True)
@blp.arguments(TraceSchema, location="headers")
@blp.arguments(ThemeSchema, location="cookies")
@blp.response(200, OvenSchema)
def set_heat(headers, cookies, number, **kwargs):
    return {"number": number, "heat": kwargs.get("heat", 0)}


@blp.route("/by-code/<recipe:code>", parameters=[{"name": "code", "in": "path", "description": "Recipe code"}])
@blp.doc(deprecated=True, summary="Oven of a recipe")
@blp.response(200, OvenSchema)
@blp.alt_response(404, schema=OvenSchema, description="No oven")
def by_code(code):
    return {"number": 1, "heat": 180}
