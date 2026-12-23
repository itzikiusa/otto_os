"""Included by its dotted name, with a further include inside."""
from pyramid.response import Response
from pyramid.view import view_config


def includeme(config):
    config.add_route("goods", "/goods")
    config.include(orders, route_prefix="orders")


def orders(config):
    config.add_route("order", "/{order_id}")
    config.add_view(change_order, route_name="order", request_method="PATCH", renderer="json")
    config.add_view(OrderView, attr="show", route_name="order", request_method="GET", renderer="json")
    config.add_view(OrderView, attr="cancel", route_name="order", request_method="DELETE")


@view_config(route_name="goods", renderer="json")
def goods(request):
    return {"goods": ["postcard"], "method": request.method}


def change_order(request):
    return {"id": request.matchdict["order_id"], "status": request.json_body["status"]}


class OrderView:
    def __init__(self, request):
        self.request = request

    def show(self):
        return {"id": self.request.matchdict["order_id"], "status": "open"}

    def cancel(self):
        return Response(status=204)
