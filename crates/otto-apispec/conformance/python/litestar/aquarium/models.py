from dataclasses import dataclass, field
from datetime import date
from enum import Enum
from typing import Generic, Literal, TypedDict, TypeVar

import msgspec
from litestar.datastructures import UploadFile
from pydantic import BaseModel, Field

T = TypeVar("T")


class Water(str, Enum):
    SALT = "salt"
    FRESH = "fresh"


@dataclass
class Fish:
    id: int
    name: str
    water: Water
    length: float | None = None
    tags: list[str] = field(default_factory=list)


@dataclass
class NewFish:
    name: str
    water: Water = Water.SALT
    length: float | None = None


@dataclass
class Page(Generic[T]):
    items: list[T]
    total: int


class Tank(msgspec.Struct, rename="camel"):
    tank_id: int
    litres: float
    opened_on: date | None = None


class TankChange(BaseModel):
    litres: float | None = None
    shape: Literal["round", "square"] = "square"
    label: str = Field(default="", alias="tankLabel")


class Reading(TypedDict):
    at: str
    celsius: float


@dataclass
class PhotoForm:
    photo: UploadFile
    caption: str = ""
