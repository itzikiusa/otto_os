from dataclasses import dataclass

from flask import Blueprint, current_app, jsonify, make_response, request

from .auth import login_required

bp = Blueprint("berths", __name__)


@dataclass
class Berth:
    id: int
    name: str
    length: float
    covered: bool = False


@bp.route("", methods=["GET"])
def list_berths():
    area = request.args.get("area")
    limit = request.args.get("limit", 20, type=int)
    return jsonify([Berth(1, area or "A1", 12.5)] * min(limit, 2))


@bp.post("")
@login_required
def create_berth():
    data = request.json
    berth = Berth(id=7, name=data["name"], length=float(data["length"]))
    response = make_response(jsonify(berth), 201)
    response.headers["Location"] = f"{request.path}/7"
    return response


@bp.get("/<int:berth_id>")
def get_berth(berth_id):
    if berth_id == 0:
        return jsonify({"error": "no such berth"}), 404
    return jsonify(Berth(berth_id, "A1", 12.5))


@bp.route("/<int:berth_id>/photo", methods=["POST"])
@login_required
def add_photo(berth_id):
    photo = request.files["photo"]
    return {"name": photo.filename, "caption": request.form.get("caption", "")}, 201


@bp.route("/<int:berth_id>/bookings", methods=["POST"])
def book(berth_id):
    guest = request.form["guest"]
    nights = request.form.get("nights", default=1, type=int)
    return {"berth": berth_id, "guest": guest, "nights": nights}


@bp.get("/session")
def session_info():
    current_app.logger.debug("session")
    return {"theme": request.cookies.get("theme"), "trace": request.headers.get("X-Trace-Id", "none")}
