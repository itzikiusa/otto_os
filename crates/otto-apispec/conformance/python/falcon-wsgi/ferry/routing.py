class TableRouter:
    """A router of our own: Falcon only asks for add_route() and find()."""

    def __init__(self):
        self._rows = []

    def add_route(self, uri_template, resource, **kwargs):
        suffix = kwargs.get("suffix")
        tail = f"_{suffix}" if suffix else ""
        method_map = {}
        for method in ("GET", "POST", "PUT", "PATCH", "DELETE"):
            responder = getattr(resource, f"on_{method.lower()}{tail}", None)
            if responder:
                method_map[method] = responder
        self._rows.append((uri_template, uri_template.strip("/").split("/"), resource, method_map))

    def find(self, uri, req=None):
        parts = uri.strip("/").split("/")
        for template, wanted, resource, method_map in self._rows:
            if len(parts) != len(wanted):
                continue
            params = {}
            for part, want in zip(parts, wanted):
                if want.startswith("{"):
                    params[want[1:-1]] = part
                elif part != want:
                    break
            else:
                return resource, method_map, params, template
        return None
