from aiohttp import web


class TicketHandler:
    def __init__(self, prefix):
        self.prefix = prefix

    async def show(self, request):
        return web.json_response({"code": self.prefix + request.match_info["code"]})

    async def buy(self, request):
        ticket = await request.json()
        return web.json_response({"code": self.prefix + "1", "seats": ticket["seats"]}, status=201)
