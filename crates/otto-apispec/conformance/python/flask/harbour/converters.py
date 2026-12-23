from werkzeug.routing import BaseConverter


class DockCodeConverter(BaseConverter):
    regex = r"[A-Za-z0-9]{1,4}"

    def to_python(self, value):
        return value.upper()


class ListConverter(BaseConverter):
    def to_python(self, value):
        return value.split("+")

    def to_url(self, values):
        return "+".join(str(v) for v in values)
