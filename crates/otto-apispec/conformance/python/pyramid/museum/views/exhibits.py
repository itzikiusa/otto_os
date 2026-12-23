from pyramid.httpexceptions import HTTPNotFound, HTTPUnauthorized
from pyramid.response import Response
from pyramid.view import view_config, view_defaults

EXHIBIT = {"id": 1, "title": "Vase", "height": 30.5, "on_loan": False, "tags": ["clay"]}


def login_needed(view):
    def wrapped(context, request):
        if request.authenticated_userid is None:
            raise HTTPUnauthorized()
        return view(context, request)

    return wrapped


@view_defaults(route_name="exhibits", renderer="json")
class ExhibitsView:
    def __init__(self, request):
        self.request = request

    @view_config(request_method="GET")
    def all(self):
        limit = int(self.request.params.get("limit", 10))
        tags = self.request.GET.getall("tag")
        return {"exhibits": [EXHIBIT] * min(limit, 2), "tags": tags}

    @view_config(request_method="POST", decorator=login_needed)
    def create(self):
        data = self.request.json_body
        self.request.response.status_int = 201
        return {**EXHIBIT, "id": 2, "title": data["title"], "height": data.get("height", 1.5)}

    @view_config(route_name="exhibit", request_method="GET")
    def one(self):
        number = int(self.request.matchdict["exhibit_id"])
        if number == 0:
            raise HTTPNotFound()
        return {**EXHIBIT, "id": number}

    @view_config(route_name="exhibit", request_method="DELETE", decorator=(login_needed,), renderer=None)
    def remove(self):
        return Response(status=204)

    @view_config(route_name="photo", request_method="PUT")
    def photo(self):
        photo = self.request.POST["photo"]
        return {"name": photo.filename, "caption": self.request.POST.get("caption", "")}


@view_config(route_name="rooms", request_method="GET", renderer="json")
def rooms(request):
    return ["east", "west"]


@view_config(route_name="room", request_method="POST", renderer="json")
def book_room(request):
    guest = request.POST["guest"]
    return {"room": request.matchdict["room"], "guest": guest}
