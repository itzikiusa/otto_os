"""Views without a serializer class: what they take and give is only in the decorators."""
from drf_spectacular.types import OpenApiTypes
from drf_spectacular.utils import (
    OpenApiExample,
    OpenApiParameter,
    OpenApiResponse,
    extend_schema,
    extend_schema_field,
    extend_schema_view,
    inline_serializer,
)
from rest_framework import serializers, status, viewsets
from rest_framework.decorators import action, api_view, permission_classes
from rest_framework.permissions import AllowAny
from rest_framework.response import Response
from rest_framework.views import APIView


class CardSerializer(serializers.Serializer):
    id = serializers.IntegerField(read_only=True)
    holder = serializers.CharField(max_length=60)
    valid_until = serializers.DateField(required=False, allow_null=True)
    colour = serializers.SerializerMethodField()

    @extend_schema_field(OpenApiTypes.STR)
    def get_colour(self, obj):
        return "blue"


class ProblemSerializer(serializers.Serializer):
    detail = serializers.CharField()


class NoteSerializer(serializers.Serializer):
    text = serializers.CharField()
    pinned = serializers.BooleanField(default=False)


CARD = {"id": 7, "holder": "Kim", "valid_until": "2027-01-31", "colour": "blue"}
PAGE = OpenApiParameter("page", OpenApiTypes.INT, description="Which page")


@extend_schema_view(
    list=extend_schema(
        parameters=[
            PAGE,
            OpenApiParameter("branch", str, required=True, enum=["north", "south"]),
            OpenApiParameter("X-Desk", str, OpenApiParameter.HEADER),
        ],
        responses=CardSerializer(many=True),
    ),
    retrieve=extend_schema(responses={200: CardSerializer, 404: ProblemSerializer}, summary="One card"),
)
class CardViewSet(viewsets.ViewSet):
    def list(self, request):
        if "branch" not in request.query_params:
            return Response({"detail": "Which branch?"}, status=status.HTTP_400_BAD_REQUEST)
        return Response([CARD])

    def retrieve(self, request, pk=None):
        if pk == "0":
            return Response({"detail": "No such card"}, status=status.HTTP_404_NOT_FOUND)
        return Response(CARD)

    @extend_schema(
        request=CardSerializer,
        responses={201: CardSerializer, 409: OpenApiResponse(ProblemSerializer, description="Has a card already")},
        examples=[OpenApiExample("Kim", value={"holder": "Kim"}, request_only=True)],
    )
    def create(self, request):
        return Response({**CARD, "holder": request.data["holder"]}, status=status.HTTP_201_CREATED)

    @extend_schema(methods=["PUT"], request=NoteSerializer, responses=NoteSerializer)
    @extend_schema(methods=["DELETE"], responses={204: None})
    @action(detail=True, methods=["put", "delete"])
    def note(self, request, pk=None):
        if request.method == "DELETE":
            return Response(status=status.HTTP_204_NO_CONTENT)
        return Response({"text": request.data["text"], "pinned": True})


class ScanView(APIView):
    @extend_schema(
        operation_id="scan_card",
        request={
            "multipart/form-data": inline_serializer(
                "Scan", {"image": serializers.FileField(), "side": serializers.ChoiceField(["front", "back"], default="front")}
            )
        },
        responses={202: inline_serializer("Scanned", {"bytes": serializers.IntegerField()})},
    )
    def post(self, request):
        return Response({"bytes": request.FILES["image"].size}, status=status.HTTP_202_ACCEPTED)

    @extend_schema(exclude=True)
    def delete(self, request):
        return Response(status=status.HTTP_204_NO_CONTENT)


@extend_schema(
    deprecated=True,
    parameters=[OpenApiParameter("code", OpenApiTypes.UUID, OpenApiParameter.PATH)],
    responses={200: OpenApiTypes.OBJECT, (200, "text/csv"): OpenApiTypes.STR},
)
@api_view(["GET"])
@permission_classes([AllowAny])
def stamps(request, code):
    return Response({"code": str(code)})
