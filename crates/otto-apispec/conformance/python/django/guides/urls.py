from django.urls import path

from .views import chapter, start

urlpatterns = [
    path("", start),
    path("chapters/<int:number>", chapter),
]
