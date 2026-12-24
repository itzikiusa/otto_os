from pyramid.httpexceptions import HTTPFound, HTTPNoContent
from pyramid.response import Response
from pyramid.view import notfound_view_config, view_config


@view_config(route_name="home", request_method="GET")
def home(request):
    return Response("<h1>Museum</h1>")


@view_config(route_name="health", renderer="string")
def health(request):
    return "ok"


@view_config(route_name="echo", request_method=("PUT", "POST"), renderer="json")
def echo(request):
    return {"method": request.method}


@view_config(route_name="echo", request_method="OPTIONS")
def echo_options(request):
    return HTTPNoContent()


@view_config(route_name="ticket", request_method="GET", renderer="json")
def ticket(request):
    return {"day": request.matchdict["day"], "format": request.matchdict["format"]}


@view_config(route_name="year", request_method="GET", renderer="json")
@view_config(route_name="colon", request_method="GET", renderer="json")
def matched(context, request):
    return dict(request.matchdict)


@view_config(route_name="files", request_method="GET", renderer="json")
def files(request):
    return {"path": list(request.matchdict["path"])}


@view_config(route_name="old", request_method="GET")
def old(request):
    raise HTTPFound(location=request.route_url("home"))


@view_config(route_name="session", request_method="GET", renderer="json")
def session(request):
    return {"theme": request.cookies.get("theme"), "trace": request.headers.get("X-Trace-Id", "none")}


# Two views of one route, told apart by a parameter.
@view_config(route_name="search", request_method="GET", renderer="json")
def search(request):
    return {"all": True}


@view_config(route_name="search", request_method="GET", request_param="q", renderer="json")
def search_words(request):
    return {"q": request.params["q"], "page": int(request.GET.get("page", 1))}


@view_config(route_name="staff", request_method="GET", permission="view", renderer="json")
def staff(request):
    return {"name": request.matchdict["name"]}


@view_config(route_name="cache", request_method="DELETE", permission="edit")
def drop_cache(request):
    return HTTPNoContent()


@view_config(route_name="hook", renderer="json")
@view_config(route_name="feed", request_method="GET", renderer="json")
def ping(request):
    return {"pong": True}


# No route: found by its name below the root object.
@view_config(name="about", request_method="GET", renderer="json")
def about(request):
    return {"about": "museum"}


@notfound_view_config(append_slash=True)
def missing(request):
    return Response("not found", status=404)
