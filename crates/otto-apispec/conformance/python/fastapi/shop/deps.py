from typing import Annotated

from fastapi import Depends, HTTPException, Query, Security, status
from fastapi.security import APIKeyHeader, HTTPBasic, HTTPBasicCredentials, OAuth2PasswordBearer, SecurityScopes

oauth2 = OAuth2PasswordBearer(tokenUrl="/api/v1/orders/token", scopes={"orders:write": "Change orders"})
basic = HTTPBasic()
key_header = APIKeyHeader(name="X-Garden-Key")


def current_user(scopes: SecurityScopes, token: Annotated[str, Depends(oauth2)]) -> str:
    if token != "letmein":
        raise HTTPException(status.HTTP_401_UNAUTHORIZED, headers={"WWW-Authenticate": "Bearer"})
    return token


def api_key(key: str = Security(key_header)) -> str:
    if key != "letmein":
        raise HTTPException(status_code=403)
    return key


def basic_user(credentials: Annotated[HTTPBasicCredentials, Depends(basic)]) -> str:
    return credentials.username


class Paging:
    def __init__(self, page: int = 1, size: Annotated[int, Query(ge=1, le=100)] = 20):
        self.page = page
        self.size = size


CurrentUser = Annotated[str, Depends(current_user)]
