from sanic import Blueprint, json

articles = Blueprint("articles", url_prefix="/articles")


@articles.get("/")
async def index(request):
    return json([{"slug": "feeding"}])


@articles.route("/<slug:slug>", methods=["GET", "DELETE"])
async def article(request, slug: str):
    if request.method == "DELETE":
        return json(None, status=204)
    return json({"slug": slug})
