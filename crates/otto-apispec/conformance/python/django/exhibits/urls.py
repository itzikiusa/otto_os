from django.urls import path

from . import views
from .api import photos

app_name = "exhibits"

urlpatterns = [
    path("", views.ExhibitList.as_view(), name="list"),
    path("<int:pk>/", views.ExhibitDetail.as_view(), name="detail"),
    path("<int:pk>/photo/", photos.PhotoUpload.as_view(folder="photos")),
    path("<int:pk>/labels/", views.labels),
    path("count/", views.CountView.as_view()),
    path("status/", views.AsyncStatus.as_view()),
]
