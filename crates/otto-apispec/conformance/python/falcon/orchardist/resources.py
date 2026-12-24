import falcon

from .hooks import require_login

TREE = {"id": 1, "kind": "Apple", "height": 4.5, "bearing": True, "rows": [1, 2]}


class HealthResource:
    def __init__(self, name="ok"):
        self._name = name

    async def on_get(self, req, resp):
        resp.content_type = falcon.MEDIA_TEXT
        resp.text = self._name


class TreeResource:
    """One class for the collection, one tree and its photo."""

    async def on_get(self, req, resp):
        limit = req.get_param_as_int("limit", min_value=1, default=10)
        kind = req.get_param("kind") or "Apple"
        resp.media = {"trees": [{**TREE, "kind": kind}] * min(limit, 2)}

    @falcon.before(require_login)
    async def on_post(self, req, resp):
        doc = await req.get_media()
        resp.media = {**TREE, "id": 2, "kind": doc["kind"], "height": doc.get("height", 1.5)}
        resp.status = falcon.HTTP_201
        resp.location = "/api/v1/trees/2"

    async def on_get_item(self, req, resp, tree_id):
        if tree_id == 0:
            raise falcon.HTTPNotFound(title="No such tree")
        resp.media = {**TREE, "id": tree_id}

    async def on_patch_item(self, req, resp, tree_id):
        changes = await req.media
        resp.media = {"id": tree_id, "height": changes["height"]}

    @falcon.before(require_login)
    async def on_delete_item(self, req, resp, tree_id):
        resp.status = falcon.HTTP_NO_CONTENT

    async def on_put_photo(self, req, resp, tree_id):
        form = await req.get_media()
        names = {}
        async for part in form:
            if part.name == "photo":
                names["photo"] = part.secure_filename
            elif part.name == "caption":
                names["caption"] = await part.text
        resp.media = names


class BatchResource:
    async def on_get(self, req, resp, batch_id):
        resp.media = {"id": str(batch_id), "weight": 2.5}


class CompareResource:
    async def on_get(self, req, resp, org, repo, usr0, branch0, usr1, branch1):
        resp.media = {"repo": f"{org}/{repo}", "left": f"{usr0}:{branch0}", "right": f"{usr1}:{branch1}"}


class EchoResource:
    async def on_get(self, req, resp, **params):
        resp.media = {name: str(value) for name, value in params.items()}


class SessionResource:
    async def on_get(self, req, resp):
        resp.media = {"theme": req.cookies.get("theme"), "trace": req.get_header("X-Trace-Id", default="none")}

    async def on_options(self, req, resp):
        resp.set_header("Allow", "GET")
        resp.status = falcon.HTTP_204


class PressResource:
    async def on_post(self, req, resp):
        form = await req.get_media()
        resp.media = {"litres": form["litres"]}
        resp.status = falcon.code_to_http_status(202)

    async def on_get(self, req, resp):
        raise falcon.HTTPMovedPermanently("/")


class HookResource:
    async def on_post(self, req, resp):
        resp.status = 204


class LiveResource:
    async def on_websocket(self, req, ws):
        await ws.accept()
        await ws.close()
