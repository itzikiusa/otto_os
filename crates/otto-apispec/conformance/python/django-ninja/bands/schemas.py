from datetime import date
from enum import Enum
from uuid import UUID

from ninja import ModelSchema, Schema
from pydantic import Field

from .models import Band


class BandOut(ModelSchema):
    class Meta:
        model = Band
        fields = ["id", "name", "genre", "members", "active"]


class Mood(str, Enum):
    loud = "loud"
    calm = "calm"


class Track(Schema):
    title: str
    seconds: int | None = None


class BandIn(Schema):
    name: str = Field(min_length=1)
    mood: Mood = Mood.loud
    founded: date | None = None
    label: UUID | None = None
    tracks: list[Track] = []
    rating: float = Field(0, alias="starRating")


class BandPatch(Schema):
    name: str | None = None
    members: int | None = None
