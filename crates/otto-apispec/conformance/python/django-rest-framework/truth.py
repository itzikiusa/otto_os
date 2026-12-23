"""Lists the URL patterns with the bound actions, the OpenAPI document of the serializers, and serves the project."""
import json
import os
import re

os.environ["DJANGO_SETTINGS_MODULE"] = "truth_settings"

import django  # noqa: E402

django.setup()

from django.contrib.auth.models import User  # noqa: E402
from django.core.management import call_command  # noqa: E402
from django.urls import get_resolver  # noqa: E402
from drf_spectacular.generators import SchemaGenerator  # noqa: E402
from rest_framework.generics import GenericAPIView  # noqa: E402

import truth_routes  # noqa: E402
from catalog.models import Author, Book, Review  # noqa: E402

call_command("makemigrations", "catalog", verbosity=0)
call_command("migrate", verbosity=0)
author = Author.objects.create(id=7, name="Ida", country="NO")
book = Book.objects.create(id=7, title="Fjords", slug="7", pages=120, price="9.50", author=author, published="2020-05-01")
Review.objects.create(id=7, book=book, stars=4, text="Fine")
User.objects.create(id=7, username="kim")

truth_routes.write(
    own_docs=lambda path, one, names: "format" in path or one.name == "api-root" or "rest_framework" in names or one.name == "schema",
)

# Only a view with a serializer declares its bodies; for the others the document would be a guess.
declared = {}
for path, _, one, _ in truth_routes.patterns(get_resolver()):
    cls = getattr(one.callback, "cls", None)
    if cls and issubclass(cls, GenericAPIView) and (cls.serializer_class or "get_serializer_class" in vars(cls)):
        plain = "/" + re.sub(r"<(?:\w+:)?(\w+)>", r"{\1}", path)
        actions = getattr(one.callback, "actions", None) or {m: m for m in ("get", "post", "put", "patch", "delete")}
        for method, action in actions.items():
            # An action without a serializer of its own only inherits the one of its class.
            function = getattr(cls, action, None)
            if hasattr(function, "mapping") and "serializer_class" not in function.kwargs:
                continue
            declared[plain, method] = True
doc = SchemaGenerator().get_schema(request=None, public=True)
doc["paths"] = {
    path: {m: op for m, op in item.items() if (path, m) in declared or path.startswith("/api/documented/")} for path, item in doc["paths"].items()
}
json.dump(json.loads(json.dumps(doc, default=str)), open("openapi.json", "w"))
call_command("runserver", f"127.0.0.1:{os.environ['PORT']}", use_reloader=False)
