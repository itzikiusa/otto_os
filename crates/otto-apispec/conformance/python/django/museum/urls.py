import os

from django.conf import settings
from django.conf.urls.i18n import i18n_patterns
from django.conf.urls.static import static
from django.contrib import admin
from django.urls import include, path, re_path, register_converter
from django.views.generic import RedirectView, TemplateView

from exhibits import views as exhibit_views
from guides import urls as guide_urls
from tickets import views as ticket_views

from . import views
from .converters import FourDigitYearConverter

register_converter(FourDigitYearConverter, "yyyy")

API = "api/"
V1 = f"{API}v1/"

# Grouped in a list instead of a module.
credit_patterns = [
    path("reports/", ticket_views.report, name="reports"),
    path("reports/<int:id>/", ticket_views.report, name="report"),
    path("charge/", ticket_views.charge),
]

urlpatterns = [
    path("", views.home, name="home"),
    path("healthz", views.health),
    path("about/", TemplateView.as_view(template_name="about.html")),
    path("old-about/", RedirectView.as_view(url="/about/", permanent=True)),
    path("admin/", admin.site.urls),
    path("accounts/", include("django.contrib.auth.urls")),
    path("articles/2003/", views.special_case_2003),
    path("articles/<yyyy:year>/", views.year_archive),
    path("articles/<yyyy:year>/<int:month>/", views.month_archive),
    path("articles/<yyyy:year>/<int:month>/<slug:slug>/", views.article_detail, name="article"),
    # Two patterns for one view, the first without the argument.
    path("blog/", views.page),
    path("blog/page<int:num>/", views.page),
    path("halls/<str:hall>/", views.hall, {"floor": 2}),
    path("documents/<path:document>", views.document),
    path("loans/<uuid:loan_id>/", views.loan),
    # Regular expressions: named groups, a group without a name, an optional outer part.
    re_path(r"^plans/(?P<floor>[0-9]{1,2})/$", views.plan),
    re_path(r"^maps/([a-z]+)/$", views.plain_map),
    re_path(r"^comments/(?:page-(?P<page_number>[0-9]+)/)?$", views.comments),
    path(V1 + "exhibits/", include("exhibits.urls")),
    path(f"{V1}tickets/", include(("tickets.urls", "tickets"), namespace="tickets")),
    path("credit/", include(credit_patterns)),
    path("<slug:gallery>-<int:gallery_id>/", include([
        path("history/", views.gallery_history),
        path("edit/", views.gallery_edit),
    ])),
    path("guides/<str:language>/", include(guide_urls), {"kind": "audio"}),
    path(os.environ["APP_HOOK_PATH"].lstrip("/"), views.hook),
    path(os.getenv("FEED_PATH", "feed.xml"), views.feed),
]

for name in ("coins", "stamps"):
    urlpatterns.append(path(f"collections/{name}/", exhibit_views.collection, {"name": name}))

urlpatterns += [path("search/", views.search)]
urlpatterns += static(settings.MEDIA_URL, document_root=settings.MEDIA_ROOT)
urlpatterns += i18n_patterns(path("visit/", views.visit), path("visit/<int:day>/", views.visit_day))

handler404 = "museum.views.not_found"
