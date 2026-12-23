from dataclasses import dataclass

from sanic import Blueprint, empty, json
from sanic.exceptions import NotFound
from sanic.request import Request
from sanic.views import HTTPMethodView

from kennel.auth import protected

dogs = Blueprint("dogs", url_prefix="/dogs", version=1, version_prefix="/svc/v")


@dataclass
class Dog:
    id: int
    name: str
    weight: float
    vaccinated: bool = True


def as_dict(dog):
    return {"id": dog.id, "name": dog.name, "weight": dog.weight, "vaccinated": dog.vaccinated}


class DogsView(HTTPMethodView):
    async def get(self, request: Request):
        limit = int(request.args.get("limit", 10))
        breeds = request.args.getlist("breed", [])
        return json({"dogs": [as_dict(Dog(1, "Rex", 12.5))] * min(limit, 2), "breeds": breeds})

    @protected
    async def post(self, request: Request):
        body = request.json
        return json(as_dict(Dog(2, body["name"], body.get("weight", 9.5))), status=201)


class DogView(HTTPMethodView):
    async def get(self, request, dog_id: int):
        if dog_id == 0:
            raise NotFound("no such dog")
        return json(as_dict(Dog(dog_id, "Rex", 12.5)))

    async def patch(self, request, dog_id: int):
        return json({"id": dog_id, "name": request.json["name"]})


class PhotoView(HTTPMethodView, attach=dogs, uri="/<dog_id:int>/photo"):
    decorators = [protected]

    async def post(self, request, dog_id: int):
        photo = request.files.get("photo")
        return json({"name": photo.name, "caption": request.form.get("caption", "")}, status=201)

    async def delete(self, request, dog_id: int):
        return empty()


dogs.add_route(DogsView.as_view(), "/")
dogs.add_route(DogView.as_view(), "/<dog_id:int>")
