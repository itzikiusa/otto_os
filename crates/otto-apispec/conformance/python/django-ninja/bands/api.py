from ninja import File, Form, Path, Router, UploadedFile
from ninja.pagination import LimitOffsetPagination, PageNumberPagination, RouterPaginated, paginate

from festival.security import AuthBearer

from .schemas import BandIn, BandOut, BandPatch, Track

router = Router(tags=["bands"])
setlists = RouterPaginated()

BAND = {"id": 1, "name": "Owls", "genre": "folk", "members": 4, "active": True}


@router.get("/", response=list[BandOut])
@paginate(PageNumberPagination, page_size=20)
def list_bands(request, genre: str = None):
    return [BAND]


@router.post("/", response={201: BandOut}, auth=AuthBearer())
def create_band(request, payload: BandIn):
    return 201, {**BAND, "name": payload.name}


@router.get("/{band_id}", response=BandOut)
def get_band(request, band_id: int):
    return {**BAND, "id": band_id}


@router.patch("/{band_id}", response=BandOut, auth=AuthBearer(), by_alias=True)
async def change_band(request, band_id: int, payload: BandPatch):
    return {**BAND, "id": band_id}


@router.delete("/{band_id}", auth=AuthBearer(), response={204: None})
def delete_band(request, band_id: int):
    return 204, None


@router.post("/{band_id}/photo")
def add_photo(request, band_id: int, photo: File[UploadedFile], caption: Form[str], more: File[list[UploadedFile]] = None):
    return {"name": photo.name, "caption": caption}


@router.post("/{band_id}/contact")
def contact(request, band_id: int, contact: Form[Track], count: Form[int] = 1):
    return {"title": contact.title, "count": count}


@router.put("/{band_id}/tracks")
def set_tracks(request, band_id: int, tracks: list[Track]):
    return {"count": len(tracks)}


@setlists.get("", response=list[Track])
def list_tracks(request, band_id: Path[int]):
    return [{"title": "Dawn"}]


@setlists.get("/top", response=list[Track])
@paginate(LimitOffsetPagination)
def top_tracks(request, band_id: Path[int]):
    return [{"title": "Dawn"}]


router.add_router("/{band_id}/setlist", setlists)
