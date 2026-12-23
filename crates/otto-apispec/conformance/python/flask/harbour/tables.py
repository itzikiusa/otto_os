"""One table of URLs, with views that are imported when they are first used."""
from werkzeug.utils import cached_property, import_string


class LazyView:
    def __init__(self, import_name):
        self.__module__, self.__name__ = import_name.rsplit(".", 1)
        self.import_name = import_name

    @cached_property
    def view(self):
        return import_string(self.import_name)

    def __call__(self, *args, **kwargs):
        return self.view(*args, **kwargs)


ROUTES = [
    ("/charts", "list_charts", ["GET"]),
    ("/charts/<int:chart_id>", "get_chart", ["GET"]),
    ("/charts/<int:chart_id>/notes", "add_note", ["POST"]),
]


def register_tables(app):
    for rule, name, methods in ROUTES:
        app.add_url_rule(rule, view_func=LazyView(f"harbour.chart_views.{name}"), methods=methods)
