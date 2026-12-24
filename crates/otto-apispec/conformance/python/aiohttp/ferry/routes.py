"""A table in the manner of Django."""
from aiohttp import web

from .views import crossings

API = "/api/v1"


def setup_routes(app):
    app.router.add_routes([
        web.get(f"{API}/crossings", crossings.list_crossings),
        web.post(API + "/crossings", crossings.create_crossing),
        web.get(API + r"/crossings/{crossing_id:\d+}", crossings.get_crossing),
        web.patch(API + r"/crossings/{crossing_id:\d+}", crossings.change_crossing),
        web.delete(API + r"/crossings/{crossing_id:\d+}", crossings.delete_crossing),
        web.put(API + r"/crossings/{crossing_id:\d+}/photo", crossings.put_photo),
        web.route("GET", "/files/{path:.*}", crossings.read_file),
        web.route("REPORT", "/crossings/report", crossings.report),
        web.get("/routes/{origin}-{target}", crossings.between),
        web.view("/schedule", crossings.ScheduleView),
        web.get("/live", crossings.live),
    ])
