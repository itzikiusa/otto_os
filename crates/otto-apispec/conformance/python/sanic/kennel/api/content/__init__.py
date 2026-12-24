from sanic import Blueprint

from .articles import articles
from .notes import notes

content = Blueprint.group(articles, notes, url_prefix="/content")
