from sanic import Blueprint, json

notes = Blueprint("notes", url_prefix="/notes", version=2)


@notes.get("/<number:int>")
async def note(request, number):
    return json({"number": number})
