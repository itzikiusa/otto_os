from falcon.routing import BaseConverter


class SeasonConverter(BaseConverter):
    def convert(self, value):
        return value.lower()
