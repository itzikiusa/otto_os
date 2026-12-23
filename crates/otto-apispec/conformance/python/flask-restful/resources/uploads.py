import werkzeug
from flask_restful import Resource, reqparse

parser = reqparse.RequestParser()
parser.add_argument("picture", type=werkzeug.datastructures.FileStorage, location="files", required=True)


class Plate(Resource):
    def __init__(self, **kwargs):
        self.store = kwargs["store"]

    def post(self, folder):
        args = parser.parse_args()
        return {"folder": folder, "store": self.store, "name": args["picture"].filename}, 201
