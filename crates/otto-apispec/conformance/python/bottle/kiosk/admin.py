from bottle import Bottle, response

from .auth import key_plugin

admin = Bottle()
admin.install(key_plugin)


@admin.delete("/cache/<region>")
def drop_cache(region):
    response.status = 204


@admin.patch("/users/<name>")
def user(name):
    return {"name": name}
