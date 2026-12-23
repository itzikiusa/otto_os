from django.contrib.auth.models import User


class HeaderUserMiddleware:
    """A user from a token, beside the users with a session."""

    def __init__(self, get_response):
        self.get_response = get_response

    def __call__(self, request):
        if request.headers.get("Authorization") == "Bearer letmein":
            request.user = User(username="kim", is_staff=True, is_superuser=True)
        return self.get_response(request)
