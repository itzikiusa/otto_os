package controllers

import (
	"github.com/kataras/iris/v12"
	"github.com/kataras/iris/v12/mvc"
)

// BookingController gets its routes from its method names.
type BookingController struct{ Ctx iris.Context }

type Booking struct {
	ID     int64  `json:"id"`
	Guest  string `json:"guest"`
	Nights int    `json:"nights"`
}

// Get answers GET /bookings.
func (c *BookingController) Get() []Booking { return []Booking{{ID: 1, Guest: "Ann", Nights: 2}} }

// GetBy answers GET /bookings/{param1:int64}.
func (c *BookingController) GetBy(id int64) (Booking, int) { return Booking{ID: id}, iris.StatusOK }

// Post answers POST /bookings.
func (c *BookingController) Post(b Booking) mvc.Result {
	return mvc.Response{Code: iris.StatusCreated, Object: b}
}

// DeleteBy answers DELETE /bookings/{param1:int64}.
func (c *BookingController) DeleteBy(id int64) int { return iris.StatusNoContent }

// GetOpenPlaces answers GET /bookings/open/places.
func (c *BookingController) GetOpenPlaces() string { return "3" }

// PutByNightsBy answers PUT /bookings/{param1:int64}/nights/{param2:int}.
func (c *BookingController) PutByNightsBy(id int64, nights int) {}

// BeforeActivation adds a route by hand.
func (c *BookingController) BeforeActivation(b mvc.BeforeActivation) {
	b.Handle("GET", "/calendar/{month:string}", "Month")
}

// Month answers GET /bookings/calendar/{month}.
func (c *BookingController) Month(month string) string { return month }
