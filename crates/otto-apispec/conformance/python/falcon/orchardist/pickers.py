import falcon

from .hooks import require_key


@falcon.before(require_key, header="X-Api-Key")
class PickerResource:
    """The hook on the class counts for each of its methods."""

    async def on_get(self, req, resp, name):
        resp.media = {"name": name}

    async def on_delete(self, req, resp, name):
        resp.status = falcon.HTTP_204


class ShiftResource(PickerResource):
    async def on_post(self, req, resp, name):
        resp.media = {"name": name, "shift": True}


def add_picker_routes(app, prefix):
    app.add_route(prefix + "/{name}", PickerResource())
    app.add_route(prefix + "/{name}/shifts", ShiftResource())
