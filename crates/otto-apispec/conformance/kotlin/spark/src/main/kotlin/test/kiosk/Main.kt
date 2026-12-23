package test.kiosk

import com.google.gson.Gson
import com.google.gson.annotations.SerializedName
import javax.servlet.MultipartConfigElement
import spark.Request
import spark.Response
import spark.ResponseTransformer
import spark.Route
import spark.Spark.*

data class Paper(val id: Long, val title: String, @SerializedName("page_count") val pages: Int, val editions: List<Edition>)

data class Edition(val city: String, val price: Double)

private val gson = Gson()
private val json = ResponseTransformer(gson::toJson)

fun main() {
    port(4567)
    kiosk()
}

fun kiosk() {
    staticFiles.location("/public")

    get("/") { _, _ -> "kiosk" }
    path("/api") {
        before("/staff/*") { req, res -> login(req, res) }
        path("/papers") {
            get("", ::listPapers, json)
            post("", "application/json", ::addPaper)
            get("/:paperId", ::showPaper, json)
            put("/:paperId", { req, res -> res.type("application/json"); gson.fromJson(req.body(), Paper::class.java) }, gson::toJson)
            patch("/:paperId/seen", ::done)
            post("/:paperId/title") { req, res ->
                res.type("application/json")
                gson.toJson(mapOf("title" to req.queryParams("title")))
            }
            delete("/:paperId", ::done)
            post("/:paperId/cover", ::cover)
        }
        path("/staff") {
            get("/rota", ::done)
        }
    }
    head("/probe", ::done)
    options("/probe", ::done)
    trace("/trace", ::done)
    get("/say/*/to/*") { req, _ -> req.splat().joinToString() }
    get("/days/:year/:month") { req, _ -> req.params(":year") + req.params("month") }
    redirect.get("/old", "/")
    for (city in listOf("oslo", "bergen")) {
        get("/cities/$city", ::done)
    }
    post(System.getenv("APP_HOOK_PATH"), ::done)
}

private fun done(req: Request, res: Response): Any {
    res.status(204)
    return ""
}

private fun login(req: Request, res: Response) {
    if (req.headers("Authorization") != "Bearer letmein") {
        res.header("WWW-Authenticate", "Bearer")
        halt(401)
    }
}

private fun listPapers(req: Request, res: Response): Any {
    val city = req.queryParamOrDefault("city", "any")
    val page = req.queryParams("page")?.toInt() ?: 1
    res.header("X-Seen", req.headers("X-Trace-Id") + req.cookie("theme"))
    res.type("application/json")
    return listOf(sample(page.toLong(), city))
}

private fun showPaper(req: Request, res: Response): Any {
    val id = req.params(":paperId").toLong()
    if (id == 0L) halt(404)
    res.type("application/json")
    return sample(id, "Daily")
}

private fun addPaper(req: Request, res: Response): Any {
    val paper = gson.fromJson(req.body(), Paper::class.java)
    res.status(201)
    res.type("application/json")
    return gson.toJson(paper)
}

private fun cover(req: Request, res: Response): Any {
    req.attribute("org.eclipse.jetty.multipartConfig", MultipartConfigElement("/tmp"))
    val part = req.raw().getPart("cover") ?: throw halt(400)
    res.status(201)
    return part.submittedFileName
}

private fun sample(id: Long, title: String) = Paper(id, title, 32, listOf(Edition("oslo", 3.5)))
