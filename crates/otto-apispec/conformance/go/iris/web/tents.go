package web

import "github.com/kataras/iris/v12"

type Tent struct {
	ID     int    `json:"id"`
	Colour string `json:"colour"`
	Beds   int    `json:"beds"`
}

type tentQuery struct {
	Colour string `url:"colour"`
	Beds   int    `url:"beds"`
}

func none(ctx iris.Context) { ctx.StatusCode(iris.StatusNoContent) }

func status(ctx iris.Context) { ctx.JSON(iris.Map{"open": true}) }

func login(ctx iris.Context) {
	if ctx.GetHeader("Authorization") != "Bearer letmein" {
		ctx.Header("WWW-Authenticate", "Bearer")
		ctx.StopWithStatus(iris.StatusUnauthorized)
		return
	}
	ctx.Next()
}

func listTents(ctx iris.Context) {
	var q tentQuery
	if err := ctx.ReadQuery(&q); err != nil {
		ctx.StopWithError(iris.StatusBadRequest, err)
		return
	}
	page := ctx.URLParamIntDefault("page", 1)
	ctx.JSON([]Tent{{ID: page, Colour: q.Colour, Beds: q.Beds}})
}

func createTent(ctx iris.Context) {
	var tent Tent
	if err := ctx.ReadJSON(&tent); err != nil {
		ctx.StopWithProblem(iris.StatusBadRequest, iris.NewProblem().Title("bad tent"))
		return
	}
	ctx.StatusCode(iris.StatusCreated)
	ctx.JSON(tent)
}

func showTent(ctx iris.Context) {
	id := ctx.Params().GetIntDefault("tentID", 0)
	if id == 0 {
		ctx.NotFound()
		return
	}
	ctx.JSON(Tent{ID: id})
}

func updateTent(ctx iris.Context) {
	colour := ctx.FormValue("colour")
	ctx.StopWithJSON(iris.StatusOK, Tent{Colour: colour})
}
