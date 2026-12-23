from sanic import Blueprint, json, text

from .auth import check_key

admin = Blueprint("admin", url_prefix="/admin")
jobs = Blueprint("jobs", url_prefix="/jobs", strict_slashes=True)
admin_group = Blueprint.group(admin, jobs, url_prefix="/internal", version=3)


@admin.middleware("request")
async def key_needed(request):
    await check_key(request)


@admin.delete("/cache/<region>")
async def drop_cache(request, region):
    return text("", status=204)


@jobs.post("/<job_id:uuid>/retry/")
async def retry(request, job_id):
    return json({"job": str(job_id)}, status=202)


@jobs.get("/list", version=4)
async def list_jobs(request):
    return json([{"id": 1}])


v1 = Blueprint("status1", version=1, url_prefix="/status")


@v1.get("/now")
def now(request):
    return json({"open": True})


v2 = v1.copy("status2", version=2)
