package middleware

import "net/http"

type AuditMiddleware struct{}

func NewAuditMiddleware() *AuditMiddleware { return &AuditMiddleware{} }

func (m *AuditMiddleware) Handle(next http.HandlerFunc) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) { next(w, r) }
}
