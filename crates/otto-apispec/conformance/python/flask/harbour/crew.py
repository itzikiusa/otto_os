"""An extension-like module: a blueprint inside a function."""
from flask import Blueprint, request, stream_with_context


def init_app(app, prefix="/crew"):
    crew = Blueprint("crew", __name__)

    @crew.route("/search")
    def search():
        name = request.args["name"]
        skills = request.args.getlist("skill")
        return {"name": name, "skills": skills}

    @crew.route("/export")
    def export():
        def rows():
            yield "id,name\n"
            yield "1,Kim\n"

        return stream_with_context(rows()), {"Content-Type": "text/csv"}

    app.register_blueprint(crew, url_prefix=prefix)
