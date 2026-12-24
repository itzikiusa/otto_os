import os

import falcon

from .resources import CrossingResource, HookResource, TicketResource
from .routing import TableRouter

application = falcon.App(router=TableRouter())
crossings = CrossingResource()
application.add_route("/crossings", crossings)
application.add_route("/crossings/{crossing_id}", crossings, suffix="one")
application.add_route("/crossings/{crossing_id}/tickets/{number}", TicketResource())
application.add_route(os.environ["APP_HOOK_PATH"], HookResource())
