from ninja import Path, Router, Schema

router = Router()


class Place(Schema):
    stage_id: int
    row: str


@router.get("")
def stage(request, stage_id: Path[int]):
    return {"stage": stage_id}


@router.get("/rows/{row}")
def row(request, place: Path[Place]):
    return {"stage": place.stage_id, "row": place.row}
