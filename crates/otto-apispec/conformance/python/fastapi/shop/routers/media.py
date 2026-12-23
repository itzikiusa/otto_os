from typing import Annotated

from fastapi import APIRouter, File, Form, UploadFile
from fastapi.responses import FileResponse, StreamingResponse


def build_media_router(prefix: str) -> APIRouter:
    router = APIRouter(prefix=prefix)

    @router.post("/photos", status_code=201)
    async def upload(photo: UploadFile, caption: Annotated[str, Form()] = ""):
        return {"name": photo.filename}

    @router.post("/albums")
    async def album(files: Annotated[list[UploadFile], File(description="Several photos")]):
        return {"count": len(files)}

    @router.get("/photos/{name}", response_class=FileResponse)
    async def photo(name: str):
        return "static/" + name

    @router.get("/feed")
    async def feed():
        return StreamingResponse(iter([b""]), media_type="text/event-stream")

    return router
