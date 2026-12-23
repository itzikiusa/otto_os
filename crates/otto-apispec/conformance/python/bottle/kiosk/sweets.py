"""An application whose routes are taken over."""
from bottle import Bottle

sweets = Bottle()


@sweets.get("/sweets")
def list_sweets():
    return {"sweets": ["liquorice"]}


with sweets:
    from bottle import get

    @get("/sweets/<name>")
    def sweet(name):
        return {"name": name}
