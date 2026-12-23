package server

import (
	"net/http"

	"github.com/gin-gonic/gin"
)

// LoginForm is posted by the sign-in page.
type LoginForm struct {
	Card     string `form:"card" json:"card" binding:"required"`
	Pin      string `form:"pin" json:"pin" binding:"required,min=4"`
	Remember bool   `form:"remember" json:"remember"`
}

type member struct {
	ID    uint64  `json:"id"`
	Name  string  `json:"name"`
	Email *string `json:"email,omitempty"`
}

type apiError struct {
	Error string `json:"error"`
}

func requireToken() gin.HandlerFunc {
	return func(c *gin.Context) {
		if c.GetHeader("Authorization") != "Bearer letmein" {
			c.Header("WWW-Authenticate", "Bearer")
			c.AbortWithStatusJSON(http.StatusUnauthorized, apiError{"login needed"})
			return
		}
		c.Next()
	}
}

func echo(c *gin.Context)      { c.String(http.StatusOK, c.Request.Method) }
func noContent(c *gin.Context) { c.Status(http.StatusNoContent) }

func login(c *gin.Context) {
	var form LoginForm
	if err := c.ShouldBind(&form); err != nil {
		c.JSON(http.StatusBadRequest, apiError{err.Error()})
		return
	}
	c.SetCookie("session", "abc", 3600, "/", "", true, true)
	c.JSON(http.StatusOK, gin.H{"token": "abc"})
}

func showFile(c *gin.Context) { c.String(http.StatusOK, c.Param("filepath")) }

func showMe(c *gin.Context) {
	theme, _ := c.Cookie("theme")
	c.Header("X-Theme", theme)
	c.JSON(http.StatusOK, member{ID: 1, Name: "Ada"})
}

func updateMe(c *gin.Context) {
	var in member
	if err := c.BindJSON(&in); err != nil {
		return
	}
	c.JSON(http.StatusAccepted, in)
}
