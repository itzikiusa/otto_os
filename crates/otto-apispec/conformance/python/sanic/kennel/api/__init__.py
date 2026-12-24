from sanic import Blueprint

from .content import content
from .dogs import dogs

api = Blueprint.group(content, dogs, url_prefix="/api")
