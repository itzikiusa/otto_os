from django.http import JsonResponse
from django.views.decorators.http import require_GET


@require_GET
def start(request, language, kind):
    return JsonResponse({"language": language, "kind": kind})


@require_GET
def chapter(request, language, number, kind):
    return JsonResponse({"language": language, "kind": kind, "chapter": number})
