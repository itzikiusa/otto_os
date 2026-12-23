from functools import wraps

from django.http import JsonResponse


def token_required(view):
    @wraps(view)
    def wrapped(request, *args, **kwargs):
        if request.headers.get("X-Api-Key") != "letmein":
            return JsonResponse({"error": "key needed"}, status=401)
        return view(request, *args, **kwargs)

    return wrapped
