"""Writes the OpenAPI documents and the URL patterns and serves the project."""
import json
import os

os.environ["DJANGO_SETTINGS_MODULE"] = "festival.settings"

import django  # noqa: E402

django.setup()

from django.core.management import call_command  # noqa: E402

import truth_routes  # noqa: E402
from festival.api import api  # noqa: E402
from festival.internal import internal_api  # noqa: E402

truth_routes.write(own_docs=lambda path, one, names: one.name in ("openapi-json", "openapi-view", "api-root"))
doc, other = (json.loads(json.dumps(a.get_openapi_schema(), default=str)) for a in (api, internal_api))
doc["paths"].update(other["paths"])
for kind, items in other["components"].items():
    doc["components"].setdefault(kind, {}).update(items)
json.dump(doc, open("openapi.json", "w"))
call_command("runserver", f"127.0.0.1:{os.environ['PORT']}", use_reloader=False)
