import json

from django.contrib.auth.mixins import LoginRequiredMixin
from django.http import HttpResponse, HttpResponseNotAllowed, JsonResponse
from django.utils.decorators import method_decorator
from django.views import View
from django.views.decorators.cache import never_cache

from .auth import token_required


def as_dict(pk, name="Vase"):
    return {"id": pk, "name": name, "weight": 1.5, "on_show": True, "maker": None}


class ExhibitList(View):
    def get(self, request):
        limit = int(request.GET.get("limit", 10))
        return JsonResponse({"results": [as_dict(1)] * min(limit, 2), "count": 1})

    @method_decorator(token_required)
    def post(self, request):
        data = json.loads(request.body)
        return JsonResponse(as_dict(2, data["name"]), status=201)


@method_decorator(never_cache, name="dispatch")
class ExhibitDetail(View):
    http_method_names = ["get", "patch", "delete", "options"]

    def get(self, request, pk):
        if pk == 0:
            return JsonResponse({"error": "no such exhibit"}, status=404)
        return JsonResponse(as_dict(pk))

    def put(self, request, pk):
        """Not reachable: put is not among the method names."""
        return HttpResponse()

    def patch(self, request, pk):
        body = json.loads(request.body)
        return JsonResponse({"id": pk, "name": body.get("name", "Vase")})

    def delete(self, request, pk):
        return HttpResponse(status=204)


class CountView(LoginRequiredMixin, View):
    def get(self, request):
        return JsonResponse({"count": 3})


class AsyncStatus(View):
    async def get(self, request):
        return JsonResponse({"open": True})


def labels(request, pk):
    if request.method == "GET":
        return JsonResponse([{"text": "Do not touch"}], safe=False)
    elif request.method == "POST":
        text = json.loads(request.body)["text"]
        return JsonResponse({"text": text}, status=201)
    return HttpResponseNotAllowed(["GET", "POST"])


def collection(request, name):
    return JsonResponse({"collection": name})
