from flask import Blueprint, abort, request

admin = Blueprint("admin", __name__, url_prefix="/admin", static_folder="assets", static_url_path="/assets")
users = Blueprint("users", __name__, url_prefix="/users")
audit = Blueprint("audit", __name__)


@admin.before_request
def check_login():
    if request.headers.get("X-Api-Key") != "letmein":
        abort(401)


@admin.get("/")
def dashboard():
    return "<p>admin</p>"


@users.route("/<username>", methods=["GET", "DELETE"])
def user(username):
    if request.method == "DELETE":
        return "", 204
    return {"username": username, "active": True}


@audit.get("/log")
def log():
    page = request.args.get("page", default=1, type=int)
    return {"page": page, "rows": [{"at": "2026-01-01", "who": "kim"}]}


users.register_blueprint(audit, url_prefix="/audit")
admin.register_blueprint(users)
