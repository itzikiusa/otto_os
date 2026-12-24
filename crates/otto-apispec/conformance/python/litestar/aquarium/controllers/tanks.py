from typing import Annotated

from litestar import Controller, Router, get, patch, post
from litestar.dto import DataclassDTO, DTOConfig
from litestar.enums import RequestEncodingType
from litestar.params import Body

from ..models import NewFish, Reading, Tank, TankChange


class FishNameDTO(DataclassDTO[NewFish]):
    config = DTOConfig(exclude={"length"})


class TankController(Controller):
    path = "/tanks"

    @get("/")
    async def list_tanks(self) -> list[Tank]:
        return [Tank(1, 200.5)]

    @patch("/{tank_id:int}")
    async def change_tank(self, tank_id: int, data: TankChange) -> Tank:
        return Tank(tank_id, data.litres or 1.5)


@get("/readings")
async def readings(limit: int = 5) -> list[Reading]:
    return [{"at": "2026-01-01", "celsius": 24.5}]


@post("/{tank_id:int}/fish", dto=FishNameDTO, return_dto=None)
async def put_fish(tank_id: int, data: NewFish) -> dict[str, str]:
    return {"name": data.name}


@post("/order")
async def order(data: Annotated[dict[str, str], Body(media_type=RequestEncodingType.URL_ENCODED)]) -> dict[str, str]:
    return data


inner = Router(path="/service", route_handlers=[readings, put_fish, order])
tank_router = Router(path="/care", route_handlers=[inner, TankController])
