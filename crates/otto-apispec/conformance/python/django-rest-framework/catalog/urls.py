from django.urls import path

from . import views

urlpatterns = [
    path("books/", views.BookList.as_view()),
    path("books/<slug:slug>/", views.BookBySlug.as_view()),
    path("books/<int:book_pk>/remove/", views.BookDelete.as_view()),
]
