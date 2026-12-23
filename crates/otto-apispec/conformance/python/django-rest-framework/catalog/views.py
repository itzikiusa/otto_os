from rest_framework import filters, generics, mixins, permissions, status, viewsets
from rest_framework.decorators import action
from rest_framework.response import Response

from .models import Author, Book, Review
from .serializers import AuthorSerializer, BookDetailSerializer, BookSerializer, LendSerializer, ReviewSerializer


class BookViewSet(viewsets.ModelViewSet):
    """Books of the library."""

    queryset = Book.objects.order_by("id")
    serializer_class = BookSerializer
    filter_backends = [filters.SearchFilter, filters.OrderingFilter]
    search_fields = ["title"]

    def get_serializer_class(self):
        if self.action == "retrieve":
            return BookDetailSerializer
        return super().get_serializer_class()

    @action(detail=True, methods=["post"], serializer_class=LendSerializer)
    def lend(self, request, pk=None):
        serializer = self.get_serializer(data=request.data)
        serializer.is_valid(raise_exception=True)
        return Response(serializer.data)

    @action(detail=False)
    def recent(self, request):
        return Response([{"id": 7, "title": "Fjords"}])

    @action(detail=True, methods=["get"], url_path="cover-image", url_name="cover", permission_classes=[permissions.AllowAny])
    def cover(self, request, pk=None):
        return Response({"cover": f"/covers/{pk}.png"})

    @cover.mapping.delete
    def delete_cover(self, request, pk=None):
        return Response(status=status.HTTP_204_NO_CONTENT)

    @action(detail=True, url_path=r"pages/(?P<number>\d+)")
    def page(self, request, pk=None, number=None):
        return Response({"book": pk, "number": number})


class AuthorViewSet(viewsets.ReadOnlyModelViewSet):
    queryset = Author.objects.order_by("id")
    serializer_class = AuthorSerializer
    permission_classes = [permissions.AllowAny]
    pagination_class = None
    lookup_value_regex = "[0-9]+"


class ReviewViewSet(mixins.CreateModelMixin, mixins.ListModelMixin, mixins.DestroyModelMixin, viewsets.GenericViewSet):
    serializer_class = ReviewSerializer
    pagination_class = None
    queryset = Review.objects.all()

    def get_queryset(self):
        return Review.objects.filter(book_id=self.kwargs["book_id"])

    def perform_create(self, serializer):
        serializer.save(book_id=self.kwargs["book_id"])


class BookList(generics.ListCreateAPIView):
    queryset = Book.objects.order_by("id")
    serializer_class = BookSerializer
    pagination_class = None
    permission_classes = [permissions.IsAuthenticatedOrReadOnly]


class BookBySlug(generics.RetrieveUpdateAPIView):
    queryset = Book.objects.all()
    serializer_class = BookSerializer
    lookup_field = "slug"


class BookDelete(generics.DestroyAPIView):
    queryset = Book.objects.all()
    serializer_class = BookSerializer
    lookup_url_kwarg = "book_pk"
