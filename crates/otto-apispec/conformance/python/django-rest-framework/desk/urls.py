from rest_framework.routers import SimpleRouter

from .views import DeskViewSet

router = SimpleRouter()
router.register("desks", DeskViewSet, basename="desk")
