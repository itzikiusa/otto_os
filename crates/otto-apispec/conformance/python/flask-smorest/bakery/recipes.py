"""Class-based views with schemas."""
from flask.views import MethodView
from flask_smorest import Blueprint, abort

from .extensions import bearer_required
from .schemas import PictureSchema, RecipeQuerySchema, RecipeSchema

blp = Blueprint("recipes", "recipes", url_prefix="/api/recipes", description="Operations on recipes")

RECIPE = {"id": 1, "name": "Rye", "kind": "bread", "vegan": True, "steps": [{"order": 1, "text": "mix"}]}


@blp.route("/")
class Recipes(MethodView):
    @blp.arguments(RecipeQuerySchema, location="query")
    @blp.response(200, RecipeSchema(many=True))
    @blp.paginate(page=1, page_size=10, max_page_size=50)
    def get(self, args, pagination_parameters):
        """List recipes

        All of them, page by page.
        """
        pagination_parameters.item_count = 1
        return [RECIPE]

    @blp.doc(security=[{"bearer": []}])
    @bearer_required
    @blp.arguments(RecipeSchema)
    @blp.response(201, RecipeSchema)
    @blp.alt_response(409, description="The name is taken")
    def post(self, new_data):
        """Add a recipe"""
        return {"id": 2, **new_data}


@blp.route("/<int:recipe_id>")
class RecipeById(MethodView):
    @blp.response(200, RecipeSchema)
    def get(self, recipe_id):
        """Get one recipe"""
        if recipe_id == 0:
            abort(404, message="Recipe not found.")
        return {**RECIPE, "id": recipe_id}

    @blp.arguments(RecipeSchema(partial=True, exclude=("steps", "notes")))
    @blp.response(200, RecipeSchema(only=("id", "name", "weight")))
    def patch(self, update_data, recipe_id):
        """Change a recipe"""
        return {**RECIPE, "id": recipe_id, **update_data}

    @blp.response(204)
    def delete(self, recipe_id):
        """Delete a recipe"""


@blp.route("/<int:recipe_id>/picture", methods=["POST"])
@blp.arguments(PictureSchema, location="files")
@blp.response(201)
def add_picture(files, recipe_id):
    """Add a picture"""
    return {"name": files["picture"].filename}
