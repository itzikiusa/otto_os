from fastapi import FastAPI

app = FastAPI(title="Partner feed")


@app.get("/stock")
def stock(since: int = 0) -> dict[str, int]:
    return {}


@app.post("/stock/{sku}/reserve")
def reserve(sku: str):
    return {"sku": sku}
