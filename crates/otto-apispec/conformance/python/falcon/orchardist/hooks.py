import falcon


async def require_login(req, resp, resource, params):
    if req.auth != "Bearer letmein":
        raise falcon.HTTPUnauthorized(title="Login needed", challenges=["Bearer"])


async def require_key(req, resp, resource, params, header="X-Api-Key"):
    if req.get_header(header) != "letmein":
        raise falcon.HTTPUnauthorized(title="Key needed")
