package loans

import (
	"net/http"
	"time"

	"github.com/gin-gonic/gin"
)

type Loan struct {
	ID      int64      `json:"id"`
	BookID  int64      `json:"book_id" binding:"required"`
	DueAt   time.Time  `json:"due_at"`
	Closed  *time.Time `json:"closed"`
	Renewed bool       `json:"-"`
}

type Desk struct{ loans map[int64]Loan }

func New() *Desk { return &Desk{loans: map[int64]Loan{}} }

const byID = "/:id"

func (d *Desk) Mount(rg *gin.RouterGroup) {
	rg.GET("/loans", d.all)
	rg.POST("/loans", audit, d.open)
	rg.GET("/loans"+byID, d.one)
	rg.POST("/loans"+byID+"/return", d.close)
}

func audit(c *gin.Context) { c.Next() }

func (d *Desk) all(c *gin.Context) { c.JSON(http.StatusOK, gin.H{"items": []Loan{{ID: 1, BookID: 2}}, "total": 1}) }

func (d *Desk) open(c *gin.Context) {
	var in Loan
	if err := c.ShouldBindJSON(&in); err != nil {
		c.JSON(http.StatusBadRequest, gin.H{"error": err.Error()})
		return
	}
	c.JSON(http.StatusCreated, in)
}

func (d *Desk) one(c *gin.Context) {
	c.JSON(http.StatusOK, Loan{ID: 1})
}

func (d *Desk) close(c *gin.Context) { c.Status(http.StatusNoContent) }
