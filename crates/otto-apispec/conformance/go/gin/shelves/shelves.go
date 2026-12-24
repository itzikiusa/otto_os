package shelves

import (
	"net/http"
	"path/filepath"

	"github.com/gin-gonic/gin"
)

type Shelf struct {
	Code  string   `json:"code" binding:"required"`
	Floor int      `json:"floor"`
	Tags  []string `json:"tags,omitempty"`
}

type search struct {
	Floor int    `form:"floor" binding:"required"`
	Sort  string `form:"sort,default=code"`
}

type key struct {
	Shelf string `uri:"shelf" binding:"required"`
	Slot  int    `uri:"slot"`
}

type trace struct {
	ID string `header:"X-Trace-Id"`
}

// Register adds the shelf pages below the given group.
func Register(parent *gin.RouterGroup) {
	g := parent.Group("/shelves")
	g.GET("", list)
	g.GET("/", list)
	g.POST("", create)
	one := g.Group("/:shelf")
	one.GET("", show)
	one.PUT("", create)
	one.PATCH("/slots/:slot", patchSlot)
	one.DELETE("", func(c *gin.Context) { c.Status(http.StatusNoContent) })
	one.POST("/photo", upload)
}

func list(c *gin.Context) {
	var q search
	if err := c.ShouldBindQuery(&q); err != nil {
		c.JSON(http.StatusUnprocessableEntity, gin.H{"error": err.Error()})
		return
	}
	page := c.DefaultQuery("page", "1")
	if after, ok := c.GetQuery("after"); ok {
		page = after
	}
	c.Header("X-Page", page)
	c.JSON(http.StatusOK, []Shelf{{Code: "A1", Floor: q.Floor, Tags: []string{q.Sort}}})
}

func create(c *gin.Context) {
	var in Shelf
	if err := c.ShouldBindJSON(&in); err != nil {
		c.JSON(http.StatusBadRequest, gin.H{"error": err.Error()})
		return
	}
	c.JSON(http.StatusCreated, in)
}

func show(c *gin.Context) {
	if c.Query("format") == "xml" {
		c.XML(http.StatusOK, Shelf{Code: c.Param("shelf")})
		return
	}
	c.JSON(http.StatusOK, Shelf{Code: c.Param("shelf")})
}

func patchSlot(c *gin.Context) {
	var k key
	var t trace
	if c.ShouldBindUri(&k) != nil || c.ShouldBindHeader(&t) != nil {
		c.AbortWithStatus(http.StatusBadRequest)
		return
	}
	c.Header("X-Trace-Id", t.ID)
	c.Status(http.StatusNoContent)
}

func upload(c *gin.Context) {
	f, err := c.FormFile("photo")
	if err != nil {
		c.JSON(http.StatusBadRequest, gin.H{"error": "photo missing"})
		return
	}
	caption := c.PostForm("caption")
	c.JSON(http.StatusCreated, gin.H{"name": filepath.Base(f.Filename), "caption": caption})
}
