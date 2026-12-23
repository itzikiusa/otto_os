"""Lists the URL patterns and serves the project."""
import os

os.environ["DJANGO_SETTINGS_MODULE"] = "museum.settings"

import django  # noqa: E402

django.setup()

from django.core.management import call_command  # noqa: E402

import truth_routes  # noqa: E402

call_command("migrate", verbosity=0)
truth_routes.write(
    own_docs=lambda path, one, names: "admin" in names or one.callback.__module__.startswith("django.contrib.auth"),
    static=lambda one: one.callback.__name__ == "serve",
    languages=("en", "de"),
)
call_command("runserver", f"127.0.0.1:{os.environ['PORT']}", use_reloader=False)
