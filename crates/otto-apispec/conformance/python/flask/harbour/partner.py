from flask import Flask

partner_app = Flask("harbour_partner", static_folder=None)


@partner_app.get("/stock")
def stock():
    return {"ropes": 4}


@partner_app.post("/stock/<sku>/reserve")
def reserve(sku):
    return {"sku": sku}, 202
