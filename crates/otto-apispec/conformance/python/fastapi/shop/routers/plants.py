from typing import Annotated

from fastapi import APIRouter, Body, Cookie, Depends, Header, Path, Query, Response, status

from ..deps import CurrentUser, Paging
from ..models import Light, Page, Plant, PlantIn, Pot, Problem, Seed

router = APIRouter(
    prefix="/plants",
    tags=["plants"],
    responses={404: {"model": Problem, "description": "No such plant"}},
)


@router.get("", response_model=Page[Plant])
async def list_plants(
    paging: Annotated[Paging, Depends()],
    light: Light | None = None,
    q: Annotated[str | None, Query(max_length=50, alias="search")] = None,
    tag: Annotated[list[str], Query()] = [],
    x_trace_id: Annotated[str | None, Header()] = None,
    theme: Annotated[str | None, Cookie()] = None,
):
    """List plants, newest first."""
    return {"items": [], "total": 0}


@router.post("", status_code=status.HTTP_201_CREATED)
async def create_plant(plant: PlantIn, user: CurrentUser) -> Plant:
    ...


@router.get("/{plant_id}", summary="One plant", operation_id="getPlant")
def get_plant(plant_id: Annotated[int, Path(ge=1)], response: Response) -> Plant:
    response.headers["X-Seen"] = "1"
    ...


@router.put("/{plant_id}", response_model=Plant, responses={409: {"model": Problem}})
def replace_plant(plant_id: int, plant: PlantIn, note: Annotated[str, Body(embed=True)] = ""):
    ...


@router.patch("/{plant_id}", response_model=Plant, response_model_exclude_unset=True)
def patch_plant(plant_id: int, changes: dict[str, str | int]):
    ...


@router.delete("/{plant_id}", status_code=204)
def delete_plant(plant_id: int, user: CurrentUser):
    ...


@router.get("/{plant_id}/light/{level}")
def set_light(plant_id: int, level: Light):
    return {"level": level}


@router.post("/{plant_id}/stock")
def add_stock(plant_id: int, item: Annotated[Pot | Seed, Body(discriminator="kind")]) -> Pot | Seed:
    return item
