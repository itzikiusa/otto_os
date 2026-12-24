import os

from django.urls import include, path, re_path
from drf_spectacular.views import SpectacularAPIView
from rest_framework import routers
from rest_framework.urlpatterns import format_suffix_patterns

from catalog import views as catalog_views
from desk import documented
from desk import views as desk_views
from desk.urls import router as desk_router

from .routers import CustomReadOnlyRouter

router = routers.DefaultRouter()
router.register(r"books", catalog_views.BookViewSet)
router.register("authors", catalog_views.AuthorViewSet, basename="author")
router.register(r"books/(?P<book_id>\d+)/reviews", catalog_views.ReviewViewSet, basename="book-reviews")
# The routes of another application, added to this router.
router.registry.extend(desk_router.registry)

plain = routers.SimpleRouter(trailing_slash=False, use_regex_path=False)
plain.register("shelves", desk_views.ShelfViewSet, basename="shelf")

cards = routers.SimpleRouter()
cards.register("cards", documented.CardViewSet, basename="card")

read_only = CustomReadOnlyRouter()
read_only.register("members", desk_views.MemberViewSet)

urlpatterns = [
    path("api/v1/", include(router.urls)),
    path("api/plain/", include((plain.urls, "plain"), namespace="plain")),
    path("api/lookup/", include(read_only.urls)),
    path("api/catalog/", include("catalog.urls")),
    path("api/documented/", include(cards.urls)),
    path("api/documented/scans/", documented.ScanView.as_view()),
    path("api/documented/stamps/<uuid:code>/", documented.stamps),
    path("api/schema/", SpectacularAPIView.as_view(), name="schema"),
    path("api-auth/", include("rest_framework.urls", namespace="rest_framework")),
    re_path(r"^api/(?P<version>(v3|v4))/hours/$", desk_views.HoursView.as_view()),
    path("healthz", desk_views.health),
    path(os.environ["APP_HOOK_PATH"].lstrip("/"), desk_views.hook),
]

urlpatterns += format_suffix_patterns([
    path("snippets/", desk_views.snippet_list),
    path("snippets/<int:pk>/", desk_views.snippet_detail),
])
