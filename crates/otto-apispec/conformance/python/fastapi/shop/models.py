from datetime import date, datetime
from decimal import Decimal
from enum import Enum
from typing import Generic, Literal, TypeVar
from uuid import UUID

from pydantic import BaseModel, ConfigDict, EmailStr, Field, computed_field

T = TypeVar("T")


class Light(str, Enum):
    shade = "shade"
    half = "half"
    sun = "sun"


class PlantBase(BaseModel):
    """What every plant record has."""

    name: str = Field(min_length=1, max_length=80, description="Common name")
    latin_name: str | None = None
    light: Light = Light.half
    price: Decimal = Field(gt=0)
    tags: list[str] = []


class PlantIn(PlantBase):
    model_config = ConfigDict(extra="forbid")

    supplier: "Supplier"


class Plant(PlantBase):
    id: int
    added_on: date
    attributes: dict[str, int] = Field(default_factory=dict)
    parent: "Plant | None" = None

    @computed_field
    @property
    def label(self) -> str:
        return f"{self.id} {self.name}"


class Supplier(BaseModel):
    code: UUID
    contact_name: str = Field(alias="contactName")


class Page(BaseModel, Generic[T]):
    items: list[T]
    total: int


class Pot(BaseModel):
    kind: Literal["pot"]
    litres: float


class Seed(BaseModel):
    kind: Literal["seed"]
    grams: int


class Problem(BaseModel):
    detail: str
    at: datetime


PlantIn.model_rebuild()
