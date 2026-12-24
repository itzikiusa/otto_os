from pyramid.httpexceptions import HTTPUnauthorized
from pyramid.response import Response
from pyramid.view import view_config, view_defaults

from .resources import Box, Boxes, Letter, Letters, People, Root, Shelf, Slot


@view_config(context=Root, renderer="json")
def front(context, request):
    return {"name": "archive"}


@view_config(context=People, request_method="GET", renderer="json")
def people(context, request):
    return [{"id": 1, "name": request.params.get("name", "Ida")}]


@view_defaults(context=Boxes, renderer="json")
class BoxesViews:
    def __init__(self, context, request):
        self.context = context
        self.request = request

    @view_config(request_method="GET")
    def index(self):
        return [{"id": 1, "label": "Maps"}]

    @view_config(request_method="POST")
    def add(self):
        self.request.response.status_int = 201
        return {"id": 2, "label": self.request.json_body["label"]}

    @view_config(name="search", request_method="GET")
    def search(self):
        return {"q": self.request.GET["q"]}


@view_config(context=Box, request_method="GET", renderer="json")
def box(context, request):
    return {"id": int(context.__name__), "label": "Maps"}


@view_config(context=Box, request_method="DELETE")
def drop(context, request):
    if request.headers.get("Authorization") != "Bearer letmein":
        raise HTTPUnauthorized()
    return Response(status=204)


@view_config(context=Box, name="move", request_method=("POST", "PUT"), renderer="json")
def move(context, request):
    return {"id": int(context.__name__), "shelf": request.json_body["shelf"]}


@view_config(context=Letters, request_method="GET", renderer="json")
@view_config(context=Letter, request_method="GET", renderer="json")
def letters(context, request):
    return {"at": context.__name__}


@view_config(route_name="shelf", context=Shelf, request_method="GET", renderer="json")
def shelf(context, request):
    return {"shelf": context.number}


@view_config(route_name="shelf", context=Slot, name="label", request_method="GET", renderer="json")
def label(context, request):
    return {"slot": context.__name__}


@view_config(route_name="loan", context=Box, request_method="GET", renderer="json")
def loan(context, request):
    return {"box": context.__name__}


@view_config(route_name="hook", request_method="POST")
def hook(context, request):
    return Response(status=204)
