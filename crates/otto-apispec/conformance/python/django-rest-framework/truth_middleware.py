from django.db import transaction


class Rollback:
    """Every call finds the same data."""

    def __init__(self, get_response):
        self.get_response = get_response

    def __call__(self, request):
        with transaction.atomic():
            response = self.get_response(request)
            transaction.set_rollback(True)
        return response
