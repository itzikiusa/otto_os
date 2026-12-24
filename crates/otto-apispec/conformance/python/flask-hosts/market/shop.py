from flask import Blueprint, jsonify

shop = Blueprint("shop", __name__)


@shop.route("/<name>", host="shops.example.test")
def show(name):
    return jsonify(name=name, open=True)


@shop.route("/<name>/hours", host="<town>.shops.example.test")
def hours(name, town):
    return jsonify(name=name, town=town)
