from django.http import JsonResponse
from django.views import View


class PhotoUpload(View):
    folder = "none"

    def post(self, request, pk):
        photo = request.FILES["photo"]
        caption = request.POST.get("caption", "")
        return JsonResponse({"id": pk, "folder": self.folder, "name": photo.name, "caption": caption}, status=201)
