from django.contrib.auth.decorators import login_required, user_passes_test
from django.http import JsonResponse
from django.views.decorators.http import require_GET, require_http_methods
from django.views.generic import FormView

from .forms import BookingForm


@require_GET
def my_tickets(request):
    return JsonResponse({"tickets": [{"code": "ABC123"}]})


class BookTicket(FormView):
    form_class = BookingForm
    http_method_names = ["post"]

    def form_valid(self, form):
        data = form.cleaned_data
        return JsonResponse({"guest": data["guest"], "seats": data["seats"], "note": data["note"]}, status=201)

    def form_invalid(self, form):
        return JsonResponse({"errors": form.errors}, status=400)


@require_GET
def check(request, code):
    return JsonResponse({"code": code, "valid": True})


@require_GET
@login_required
def report(request, id=None):
    return JsonResponse({"id": id or 0})


@user_passes_test(lambda user: user.is_staff)
@require_http_methods(["POST"])
def charge(request):
    return JsonResponse({"charged": True})
