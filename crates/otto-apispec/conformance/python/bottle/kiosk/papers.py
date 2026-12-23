from bottle import HTTPError, request, response

from .auth import login_required

PAPER = {"id": 1, "title": "Morning", "price": 2.5, "sold_out": False, "sections": ["news"]}


def list_papers():
    limit = request.query.get("limit", default=10, type=int)
    sections = request.query.getall("section")
    return {"papers": [PAPER] * min(limit, 2), "sections": sections}


def create_paper():
    data = request.json
    response.status = 201
    return {**PAPER, "id": 2, "title": data["title"], "price": data.get("price", 1.5)}


def get_paper(paper_id):
    if paper_id == 0:
        raise HTTPError(404)
    return {**PAPER, "id": paper_id}


def set_cover(paper_id):
    upload = request.files.get("cover")
    note = request.forms.get("note", "")
    return {"name": upload.filename, "note": note}


def order(paper_id):
    guest = request.forms.guest
    copies = int(request.forms.get("copies") or 1)
    return {"guest": guest, "copies": copies}


def delete_paper(paper_id):
    response.status = 204


def setup(app, prefix):
    app.get(prefix, callback=list_papers)
    app.post(prefix, callback=create_paper, apply=[login_required])
    app.get(prefix + "/<paper_id:int>", callback=get_paper)
    app.put(f"{prefix}/<paper_id:int>/cover")(set_cover)
    app.post(f"{prefix}/<paper_id:int>/orders")(order)
    app.delete(prefix + "/<paper_id:int>")(login_required(delete_paper))
