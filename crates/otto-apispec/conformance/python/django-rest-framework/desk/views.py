from django.contrib.auth.models import User
from rest_framework import status, viewsets
from rest_framework.decorators import action, api_view, authentication_classes, parser_classes, permission_classes
from rest_framework.exceptions import NotFound
from rest_framework.parsers import FormParser, MultiPartParser
from rest_framework.permissions import AllowAny
from rest_framework.response import Response
from rest_framework.versioning import URLPathVersioning
from rest_framework.views import APIView

from .serializers import MemberSerializer


class DeskViewSet(viewsets.ViewSet):
    """A view set without a model: only the methods that exist are routed."""

    def list(self, request):
        floor = request.query_params.get("floor")
        return Response([{"id": 1, "floor": floor}])

    def create(self, request):
        return Response({"id": 2, "name": request.data["name"]}, status=status.HTTP_201_CREATED)

    def retrieve(self, request, pk=None):
        if pk == "0":
            raise NotFound()
        return Response({"id": pk})

    def destroy(self, request, pk=None):
        return Response(status=204)

    @action(methods=["post", "delete"], detail=True)
    def seat(self, request, pk=None):
        return Response({"id": pk, "taken": request.method == "POST"})


class ShelfViewSet(viewsets.ViewSet):
    permission_classes = [AllowAny]
    lookup_field = "code"
    lookup_value_converter = "str"

    def list(self, request):
        return Response([{"code": "A"}])

    def update(self, request, code=None):
        return Response({"code": code, "height": request.data["height"]})

    def partial_update(self, request, code=None):
        return Response({"code": code, "partial": True})

    @action(detail=False, methods=["get"], url_path="by-height/<int:height>")
    def by_height(self, request, height=None):
        return Response([{"code": "A", "height": height}])


class MemberViewSet(viewsets.ReadOnlyModelViewSet):
    queryset = User.objects.order_by("id")
    serializer_class = MemberSerializer
    lookup_field = "username"

    @action(detail=True)
    def loans(self, request, username=None):
        return Response({"username": username, "loans": 2})


class HoursView(APIView):
    versioning_class = URLPathVersioning
    permission_classes = [AllowAny]

    def get(self, request, *args, **kwargs):
        return Response({"version": request.version, "open": "09:00"})


@api_view()
@permission_classes([AllowAny])
def health(request):
    return Response({"status": "ok"})


@api_view(["POST"])
@authentication_classes([])
@permission_classes([])
def hook(request):
    return Response(status=status.HTTP_202_ACCEPTED)


@api_view(["GET", "POST"])
@parser_classes([MultiPartParser, FormParser])
def snippet_list(request, format=None):
    if request.method == "GET":
        return Response([{"id": 1}])
    scan = request.FILES["scan"]
    return Response({"name": scan.name, "title": request.POST.get("title", "")}, status=status.HTTP_201_CREATED)


@api_view(["PUT", "DELETE"])
def snippet_detail(request, pk, format=None):
    if request.method == "PUT":
        return Response({"id": pk, "code": request.data["code"]})
    return Response(status=status.HTTP_204_NO_CONTENT)
