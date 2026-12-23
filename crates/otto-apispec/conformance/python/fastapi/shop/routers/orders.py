from typing import Annotated

from fastapi import APIRouter, Depends, Form, Security
from fastapi.security import OAuth2PasswordRequestForm
from pydantic import BaseModel

from ..deps import basic_user, current_user

router = APIRouter(prefix="/orders")


class Line(BaseModel):
    plant_id: int
    quantity: int = 1


class Order(BaseModel):
    id: str
    lines: list[Line]


@router.get("/")
def list_orders() -> list[Order]:
    return []


@router.post("/", response_model=Order, status_code=201, dependencies=[Security(current_user, scopes=["orders:write"])])
def create_order(lines: list[Line]):
    ...


@router.get("/{order_id}/lines/{line_no}", response_model=Line | None)
def order_line(order_id: str, line_no: int):
    return None


@router.post("/token")
def token(form: Annotated[OAuth2PasswordRequestForm, Depends()]):
    return {"access_token": form.username, "token_type": "bearer"}


@router.post("/{order_id}/pay")
def pay(order_id: str, card: Annotated[str, Form()], cvc: Annotated[str, Form(min_length=3)], user: str = Depends(basic_user)):
    return {"paid": True}
