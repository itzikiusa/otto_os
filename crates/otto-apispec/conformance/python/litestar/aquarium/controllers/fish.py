from typing import Annotated

from litestar import Controller, delete, get, post, put
from litestar.di import Provide
from litestar.enums import RequestEncodingType
from litestar.exceptions import NotFoundException
from litestar.openapi.datastructures import ResponseSpec
from litestar.params import Body, Parameter

from ..guards import bearer_guard
from ..models import Fish, NewFish, Page, PhotoForm, Water


async def provide_paging(page: int = 1, size: Annotated[int, Parameter(ge=1, le=50)] = 10) -> tuple[int, int]:
    return page, size


class FishController(Controller):
    path = "/fish"
    tags = ["fish"]
    dependencies = {"paging": Provide(provide_paging)}

    @get()
    async def list_fish(self, paging: tuple[int, int], water: Water | None = None, name: list[str] | None = None) -> Page[Fish]:
        return Page(items=[Fish(1, "Nemo", water or Water.SALT)], total=paging[1])

    @post(guards=[bearer_guard], security=[{"BearerToken": []}], raises=[NotFoundException])
    async def create_fish(self, data: NewFish) -> Fish:
        return Fish(2, data.name, data.water, data.length)

    @get("/{fish_id:int}", responses={404: ResponseSpec(data_container=NewFish, description="No such fish")})
    async def get_fish(self, fish_id: int) -> Fish:
        if fish_id == 0:
            raise NotFoundException()
        return Fish(fish_id, "Nemo", Water.SALT)

    @put("/{fish_id:int}")
    async def replace_fish(self, fish_id: int, data: NewFish) -> Fish:
        return Fish(fish_id, data.name, data.water)

    @delete(path="/{fish_id:int}", guards=[bearer_guard])
    async def delete_fish(self, fish_id: int) -> None:
        return None

    @post("/{fish_id:int}/photo")
    async def add_photo(
        self, fish_id: int, data: Annotated[PhotoForm, Body(media_type=RequestEncodingType.MULTI_PART)]
    ) -> dict[str, str]:
        return {"name": data.photo.filename, "caption": data.caption}

    @get("/session")
    async def session(
        self,
        trace: Annotated[str, Parameter(header="X-Trace-Id")],
        theme: Annotated[str | None, Parameter(cookie="theme")] = None,
        sort_by: Annotated[str, Parameter(query="sortBy")] = "name",
    ) -> dict[str, str | None]:
        return {"trace": trace, "theme": theme, "sort": sort_by}
