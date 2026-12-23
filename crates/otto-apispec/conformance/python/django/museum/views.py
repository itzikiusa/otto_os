from django.http import FileResponse, Http404, HttpResponse, HttpResponseRedirect, JsonResponse, StreamingHttpResponse
from django.shortcuts import render
from django.views.decorators.http import require_GET, require_http_methods, require_POST, require_safe


def home(request):
    return render(request, "about.html")


def health(request):
    return HttpResponse("ok", content_type="text/plain")


@require_GET
def special_case_2003(request):
    return JsonResponse({"year": 2003})


@require_GET
def year_archive(request, year):
    return JsonResponse({"year": year, "articles": []})


@require_safe
def month_archive(request, year, month):
    return JsonResponse({"year": year, "month": month})


@require_http_methods(["GET", "PUT", "DELETE"])
def article_detail(request, year, month, slug):
    if request.method == "DELETE":
        return HttpResponse(status=204)
    if request.method == "PUT":
        return JsonResponse({"slug": slug, "saved": True}, status=202)
    return JsonResponse({"slug": slug, "year": year, "month": month})


@require_GET
def page(request, num=1):
    return JsonResponse({"page": num})


@require_GET
def hall(request, hall, floor):
    return JsonResponse({"hall": hall, "floor": floor})


@require_GET
def document(request, document):
    response = StreamingHttpResponse(iter([document]), content_type="text/plain")
    return response


@require_GET
def loan(request, loan_id):
    if loan_id.int == 0:
        raise Http404("no such loan")
    return JsonResponse({"id": str(loan_id), "returned": False})


@require_GET
def plan(request, floor):
    return JsonResponse({"floor": floor})


@require_GET
def plain_map(request, area):
    return JsonResponse({"area": area})


@require_GET
def comments(request, page_number=1):
    return JsonResponse({"page": int(page_number)})


@require_GET
def gallery_history(request, gallery, gallery_id):
    return JsonResponse([{"gallery": gallery, "id": gallery_id}], safe=False)


@require_POST
def gallery_edit(request, gallery, gallery_id):
    title = request.POST["title"]
    return JsonResponse({"gallery": gallery, "id": gallery_id, "title": title})


@require_POST
def hook(request):
    return HttpResponse(status=204)


@require_GET
def feed(request):
    return HttpResponse("<rss/>", content_type="application/rss+xml")


@require_GET
def search(request):
    query = request.GET.get("q", "")
    tags = request.GET.getlist("tag")
    response = JsonResponse({"q": query, "tags": tags, "theme": request.COOKIES.get("theme")})
    response["X-Trace-Id"] = request.headers.get("X-Trace-Id", "none")
    return response


@require_GET
def visit(request):
    return HttpResponseRedirect("/about/")


@require_GET
async def visit_day(request, day):
    return JsonResponse({"day": day, "open": True})


def not_found(request, exception):
    return JsonResponse({"error": "not found"}, status=404)
