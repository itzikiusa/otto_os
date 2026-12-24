from http import HTTPStatus

from flask import abort, request


def list_charts():
    return [{"id": 1, "title": "Inner bay"}]


def get_chart(chart_id):
    if chart_id == 0:
        abort(HTTPStatus.NOT_FOUND)
    return {"id": chart_id, "title": "Inner bay"}


def add_note(chart_id):
    payload = request.get_json(force=True)
    text = payload["text"]
    tags = payload.get("tags", [])
    return {"chart": chart_id, "text": text, "tags": tags}, HTTPStatus.CREATED
