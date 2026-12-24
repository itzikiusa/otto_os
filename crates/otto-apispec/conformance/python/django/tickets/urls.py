from django.contrib.auth.decorators import login_required
from django.urls import path, re_path

from . import views

urlpatterns = [
    path("", login_required(views.my_tickets), name="mine"),
    path("book", views.BookTicket.as_view(), name="book"),
    re_path(r"^(?P<code>[A-Z0-9]{6})/check$", views.check),
]
