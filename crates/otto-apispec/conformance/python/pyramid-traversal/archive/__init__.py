import os

from pyramid.config import Configurator

from .resources import Root, Shelf


def main(global_config=None, **settings):
    with Configurator(settings=settings, root_factory=Root) as config:
        # The rest of the address is looked up in the tree below the shelf.
        config.add_route("shelf", "/shelves/{shelf}/*traverse", factory=Shelf)
        config.add_route("loan", "/loans/{box_id}", traverse="/boxes/{box_id}")
        config.add_route("hook", os.environ["APP_HOOK_PATH"])
        config.scan(".views")
    return config.make_wsgi_app()
