"""A language code as a prefix, taken out of the arguments before a view sees it."""
from flask import Blueprint, g

guide = Blueprint("guide", __name__)


@guide.url_defaults
def add_language(endpoint, values):
    values.setdefault("lang_code", g.get("lang_code", "en"))


@guide.url_value_preprocessor
def pull_language(endpoint, values):
    g.lang_code = values.pop("lang_code")


@guide.route("/")
def start():
    return {"language": g.lang_code}


@guide.route("/chapters/<int:number>")
def chapter(number):
    return {"language": g.lang_code, "chapter": number}
