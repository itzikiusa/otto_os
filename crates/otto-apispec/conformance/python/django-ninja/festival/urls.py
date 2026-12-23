import os

from django.urls import path

from .api import api, received
from .internal import internal_api

urlpatterns = [
    path("api/", api.urls),
    path("internal/", internal_api.urls),
    path(os.environ["APP_HOOK_PATH"].lstrip("/"), received),
]
