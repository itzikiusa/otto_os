from ninja import Router
from ninja.orm import create_schema

from .models import Band

FeeOut = create_schema(Band, name="FeeOut", fields=["id", "name", "fee"])
FeeIn = create_schema(Band, name="FeeIn", exclude=["id", "active"], optional_fields=["members"], custom_fields=[("currency", str, "EUR")])

router = Router(tags=["fees"])


@router.get("/{band_id}", response=FeeOut)
def get_fee(request, band_id: int):
    return {"id": band_id, "name": "Owls", "fee": "120.50"}


@router.post("", response={201: FeeOut})
def set_fee(request, payload: FeeIn):
    return 201, {"id": 1, "name": payload.name, "fee": payload.fee}
