from .security import StaffOnly


def includeme(config):
    config.add_route("home", "/")
    config.add_route("health", "/healthz", request_method="GET")
    config.add_route("echo", "/echo")
    config.add_route("ticket", "/tickets/{day}.{format}")
    config.add_route("year", r"/years/{year:\d{4}}/{title:[a-z]+}")
    config.add_route("colon", "/letters/:letter")
    config.add_route("files", "/files/*path")
    config.add_route("old", "/old")
    config.add_route("session", "session")
    config.add_route("search", "/search")
    config.add_route("staff", "/staff/{name}", factory=StaffOnly)
    config.add_route("cache", "/cache/{region}", factory="museum.security.StaffOnly", request_method=("DELETE", "POST"))
    config.add_route("site", "/site", static=True)
